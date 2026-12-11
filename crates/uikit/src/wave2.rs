//! Wave 2: the UIKit framework surface routed through the
//! HLE dispatcher with real behavior — fonts, images, colors,
//! controls, containers, tables, gestures, layout, and the
//! responder chain, all backed by the runtime's view tree,
//! layer tree, text metrics, and event delivery.
//!
//! State that does not fit the original model structs lives
//! in `Wave2State`, keyed by the same view/controller/aux
//! handles the rest of the runtime uses. Handlers run from
//! `UIKitRuntime::dispatch_class` / `dispatch_value` as the
//! fallback after the original match arms, so every selector
//! declared in `declared_methods` lands here or in a bridge
//! interception (data-source round-trips, animation blocks,
//! presentation lifecycle).

use crate::*;
use coregraphics::{CGColor, CGContext, CGFont, CGPoint, CGRect, CGSize};
use std::collections::HashMap;

pub mod containers;
pub mod controls;
pub mod draw;
pub mod misc;
pub mod text;

/// A reference to an object the runtime may not own: a host
/// handle, or a raw guest address (a delegate, target, or
/// guest view the bridge hosts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObjRef {
    pub id: u64,
    pub guest: bool,
}

impl ObjRef {
    pub fn handle(id: u64) -> Self {
        Self { id, guest: false }
    }
    pub fn guest(addr: u64) -> Self {
        Self { id: addr, guest: true }
    }
    pub fn is_nil(&self) -> bool {
        self.id == 0
    }
}

/// One callback the bridge must deliver to guest code (or
/// re-dispatch) after the current dispatch returns. Queued
/// during dispatch and touch handling; drained by the bridge
/// with the state borrow released.
#[derive(Debug, Clone, PartialEq)]
pub enum Wave2Event {
    /// A scroll view's offset changed (programmatic or drag).
    ScrollDidScroll { view: ViewId },
    ScrollWillBeginDragging { view: ViewId },
    ScrollDidEndDragging { view: ViewId, decelerate: bool },
    ScrollDidEndDecelerating { view: ViewId },
    ScrollDidZoom { view: ViewId },
    ScrollWillBeginZooming { view: ViewId },
    ScrollDidEndZooming { view: ViewId, scale: f64 },
    /// A table row was selected (delegate gate already passed).
    TableDidSelect { view: ViewId, section: usize, row: usize },
    TableDidDeselect { view: ViewId, section: usize, row: usize },
    TableWillDisplayCell { view: ViewId, section: usize, row: usize },
    TableDidEndDisplayingCell { view: ViewId, section: usize, row: usize },
    CollectionDidSelect { view: ViewId, section: usize, item: usize },
    CollectionDidDeselect { view: ViewId, section: usize, item: usize },
    CollectionWillDisplayCell { view: ViewId, section: usize, item: usize },
    CollectionDidEndDisplayingCell { view: ViewId, section: usize, item: usize },
    PickerDidSelect { view: ViewId, row: i64, component: i64 },
    /// A gesture recognizer fired; deliver to its targets.
    GestureFired { gesture: GestureId },
    /// An alert action was chosen; run its handler, dismiss.
    AlertActionChosen { alert: AlertId, action: u64 },
    /// A menu action was chosen; run its handler.
    MenuActionChosen { action: u64 },
    /// A bar button item was tapped; deliver target/action.
    BarItemTapped { item: u64 },
    /// Navigation will/did show a controller.
    NavWillShow { nav: NavigationControllerId, controller: ControllerId },
    NavDidShow { nav: NavigationControllerId, controller: ControllerId },
    /// A tab was selected.
    TabDidSelect { tab: TabBarControllerId, controller: ControllerId },
    /// A view needs its guest `layoutSubviews` called.
    LayoutSubviews { view: ViewId },
    /// A controller's view finished layout.
    ViewDidLayoutSubviews { controller: ControllerId },
    /// A view's traits changed; call `traitCollectionDidChange:`.
    TraitChanged { view: ViewId },
    /// A view's tint changed; call `tintColorDidChange`.
    TintChanged { view: ViewId },
    /// Search text changed; update results + delegate.
    SearchTextChanged { bar: ViewId },
    SearchButtonClicked { bar: ViewId },
    SearchCancelClicked { bar: ViewId },
    SearchScopeChanged { bar: ViewId },
    /// Text field editing lifecycle.
    TextFieldDidBegin { view: ViewId },
    TextFieldDidEnd { view: ViewId },
    TextFieldDidChange { view: ViewId },
    TextViewDidBegin { view: ViewId },
    TextViewDidEnd { view: ViewId },
    TextViewDidChange { view: ViewId },
    /// A page view controller finished a turn.
    PageDidFinish { page: PageViewControllerId, completed: bool },
    /// A split view controller collapsed or expanded.
    SplitDisplayChanged { split: SplitViewControllerId },
    /// A document picker picked a document.
    DocumentPicked { picker: DocumentPickerId, url: String },
    DocumentPickerCancelled { picker: DocumentPickerId },
    /// An image picker picked media.
    ImagePicked { picker: ControllerId },
    ImagePickerCancelled { picker: ControllerId },
    /// A popover was dismissed by the user.
    PopoverDismissed { popover: PopoverId },
    /// Hierarchy callbacks for guest views.
    DidAddSubview { view: ViewId, subview: ViewId },
    WillRemoveSubview { view: ViewId, subview: ViewId },
    WillMoveToSuperview { view: ViewId, superview: Option<ViewId> },
    DidMoveToSuperview { view: ViewId },
    WillMoveToWindow { view: ViewId, window: Option<ViewId> },
    DidMoveToWindow { view: ViewId },
    /// A controller's view is about to lay out.
    ViewWillLayoutSubviews { controller: ControllerId },
    /// The device orientation changed.
    OrientationChanged { orientation: i64 },
    /// A dynamic color provider block needs resolving.
    DynamicColor { color: u64, block: u64 },
    /// A table needs its data source re-queried.
    ReloadTable { view: ViewId },
    /// A collection needs its data source re-queried.
    ReloadCollection { view: ViewId },
    /// A picker needs its data source re-queried.
    ReloadPicker { view: ViewId },
    /// Run a guest block, then its completion.
    Animate { block: u64, completion: u64, duration: f64 },
    /// Deliver a target/action pair.
    Action { sender: ViewId, target: u64, action: String },
    /// A controller's view loaded; call guest `viewDidLoad`.
    ViewDidLoad { controller: ControllerId },
    /// Appearance transitions; call the guest lifecycle IMPs.
    ViewWillAppear { controller: ControllerId, animated: bool },
    ViewDidAppear { controller: ControllerId, animated: bool },
    ViewWillDisappear { controller: ControllerId, animated: bool },
    ViewDidDisappear { controller: ControllerId, animated: bool },
    /// Parent containment callbacks.
    WillMoveToParent { controller: ControllerId, parent: Option<ControllerId> },
    DidMoveToParent { controller: ControllerId, parent: Option<ControllerId> },
    /// A presentation finished; run the completion block.
    PresentationFinished { controller: ControllerId, completion: u64 },
    /// An activity sheet finished; run its completion block
    /// with the chosen activity type (empty = cancelled).
    ActivityFinished { controller: ControllerId, activity_type: String },
    /// A search controller's active state changed.
    SearchActiveChanged { controller: ControllerId, active: bool },
    /// Run a guest block with one object argument.
    BlockWithArg { block: u64, arg: u64 },
}

/// Extended Wave 2 state. Maps key on the runtime's existing
/// handles: `ViewId` for views, `ControllerId` for
/// controllers, aux handles for value objects.
#[derive(Debug, Default)]
pub struct Wave2State {
    pub view_ext: HashMap<ViewId, ViewExt>,
    pub label_ext: HashMap<ViewId, LabelExt>,
    pub button_ext: HashMap<ViewId, ButtonExt>,
    pub control_ext: HashMap<ViewId, ControlExt>,
    pub scroll_ext: HashMap<ViewId, ScrollExt>,
    pub table_ext: HashMap<ViewId, TableExt>,
    pub collection_ext: HashMap<ViewId, CollectionExt>,
    pub cell_ext: HashMap<ViewId, CellExt>,
    pub image_view_ext: HashMap<ViewId, ImageViewExt>,
    pub stack_ext: HashMap<ViewId, StackExt>,
    pub text_field_ext: HashMap<ViewId, TextFieldExt>,
    pub text_view_ext: HashMap<ViewId, TextViewExt>,
    pub search_bar_ext: HashMap<ViewId, SearchBarExt>,
    pub nav_bar_ext: HashMap<ViewId, NavBarExt>,
    pub tab_bar_ext: HashMap<ViewId, TabBarExt>,
    pub toolbar_ext: HashMap<ViewId, ToolbarExt>,
    pub indicator_ext: HashMap<ViewId, IndicatorExt>,
    pub progress_ext: HashMap<ViewId, ProgressExt>,
    pub page_ext: HashMap<ViewId, PageExt>,
    pub segmented_ext: HashMap<ViewId, SegmentedExt>,
    pub slider_ext: HashMap<ViewId, SliderExt>,
    pub switch_ext: HashMap<ViewId, SwitchExt>,
    pub stepper_ext: HashMap<ViewId, StepperExt>,
    pub picker_ext: HashMap<ViewId, PickerExt>,
    pub date_ext: HashMap<ViewId, DateExt>,
    pub controller_ext: HashMap<ControllerId, ControllerExt>,
    pub nav_ext: HashMap<NavigationControllerId, NavExt>,
    pub tab_ext: HashMap<TabBarControllerId, TabExt>,
    pub split_ext: HashMap<SplitViewControllerId, SplitExt>,
    pub page_controller_ext: HashMap<PageViewControllerId, PageControllerExt>,
    pub search_controller_ext: HashMap<SearchControllerId, SearchControllerExt>,
    pub activity_ext: HashMap<ActivityId, ActivityExt>,
    pub doc_picker_ext: HashMap<DocumentPickerId, DocPickerExt>,
    pub image_picker_ext: HashMap<ControllerId, ImagePickerExt>,
    pub alert_ext: HashMap<AlertId, AlertExt>,
    pub popover_ext: HashMap<PopoverId, PopoverExt>,
    pub refresh_ext: HashMap<ViewId, RefreshExt>,
    pub nav_items: HashMap<u64, NavItemState>,
    pub bar_item_ext: HashMap<u64, BarItemExt>,
    pub tab_item_ext: HashMap<u64, TabItemExt>,
    pub appearances: HashMap<u64, AppearanceState>,
    pub color_ext: HashMap<u64, ColorExt>,
    pub descriptors: HashMap<u64, DescriptorState>,
    pub images: HashMap<u64, ImageState>,
    pub image_cache: HashMap<String, u64>,
    pub symbol_cache: HashMap<(String, i32, i32), u64>,
    pub symbol_configs: HashMap<u64, SymbolConfig>,
    pub bundle_files: HashMap<String, Vec<u8>>,
    pub bundle_fonts: HashMap<String, CGFont>,
    pub gesture_ext: HashMap<GestureId, GestureExt>,
    /// Text input view -> input accessory view, drawn above
    /// the keyboard while the input is first responder.
    pub input_accessory_views: HashMap<ViewId, ViewId>,
    pub constraints: HashMap<u64, ConstraintState>,
    pub anchors: HashMap<u64, AnchorState>,
    pub guides: HashMap<u64, GuideState>,
    pub layouts: HashMap<u64, LayoutState>,
    pub layout_objects: HashMap<u64, LayoutObjectState>,
    pub layout_attrs: HashMap<u64, LayoutAttrState>,
    pub invalidation_contexts: HashMap<u64, InvalidationState>,
    pub index_paths: HashMap<u64, (usize, usize)>,
    pub text_ranges: HashMap<u64, (usize, usize)>,
    pub text_positions: HashMap<u64, usize>,
    pub button_configs: HashMap<u64, ButtonConfigState>,
    pub sheets: HashMap<u64, SheetState>,
    pub current_traits: u64,
    pub coordinate_spaces: HashMap<u64, u64>,
    pub activity_objects: HashMap<u64, ActivityObjectState>,
    pub feedback: HashMap<u64, i64>,
    /// Guest haptic intents awaiting the bridge drain.
    /// Bounded and coalescing; see `crate::haptics::enqueue`.
    pub haptic_queue: std::collections::VecDeque<crate::haptics::HapticIntent>,
    /// Generators that called `prepare`. Android's Vibrator
    /// needs no warm-up, so prepare only records readiness;
    /// the flag keeps the call observable to probes.
    pub haptic_prepared: std::collections::HashSet<u64>,
    pub effects: HashMap<u64, EffectState>,
    pub animators: HashMap<u64, AnimatorState>,
    pub print_formatters: HashMap<u64, FormatterState>,
    pub doc_interactions: HashMap<u64, DocInteractionState>,
    pub shortcut_items: HashMap<u64, ShortcutItemState>,
    pub renderers: HashMap<u64, RendererState>,
    pub accessibility_elements: HashMap<u64, AccessibilityElementState>,
    pub accessibility_actions: HashMap<u64, AccessibilityActionState>,
    pub detents: HashMap<u64, DetentState>,
    pub list_contents: HashMap<u64, ListContentState>,
    pub cell_states: HashMap<u64, CellConfigState>,
    pub alert_actions: HashMap<u64, AlertActionState>,
    pub menu_elements: HashMap<u64, MenuElementState>,
    pub trait_objects: HashMap<u64, TraitState>,
    pub pasteboards: HashMap<u64, PasteboardState>,
    pub paths: HashMap<u64, PathState>,
    /// Standalone guest layers not attached under a view
    /// (guest QuartzCore slice). Attached layers live in
    /// the owning view's layer tree.
    pub detached_layers: HashMap<u32, CALayer>,
    /// Next standalone layer id offset (ids start at
    /// 1_000_000 so they never collide with view ids).
    pub next_layer_id: u32,
    pub touches: HashMap<u64, TouchState>,
    pub events: HashMap<u64, EventState>,
    pub print_infos: HashMap<u64, PrintInfoState>,
    pub textkit: text::TextKitState,
    pub app: AppState,
    pub device: DeviceState,
    pub screen: ScreenState,
    pub accessibility_settings: AccessibilitySettings,
    /// The UIGraphics context stack (image contexts and the
    /// context a guest `drawRect:` draws into).
    pub graphics_stack: Vec<CGContext>,
    /// PDF contexts under construction.
    pub pdf_stack: Vec<PdfState>,
    /// Callbacks queued for the bridge to deliver.
    pub pending_events: Vec<Wave2Event>,
    /// The current touch sequence, when a finger is down.
    pub touch_tracking: Option<TouchTracking>,
    /// Logical clock for touch timestamps, milliseconds.
    pub clock_ms: u64,
    /// Last tap, for tap-count and double-tap recognition.
    pub last_tap: Option<(u64, f32, f32, u32)>,
    /// Single-tap recognizers waiting on a double-tap failure.
    pub pending_tap_failures: Vec<(GestureId, u64)>,
    /// The first responder when it is a controller or a guest
    /// object (views use `UIKitRuntime::first_responder`).
    pub first_responder_controller: Option<ControllerId>,
    pub first_responder_guest: u64,
    /// Key window handle, 0 when none.
    pub key_window: u64,
    /// Aux handle to class name, for result conversion.
    pub aux_class: HashMap<u64, String>,
    /// Animation contexts from beginAnimations/commitAnimations.
    pub animation_contexts: Vec<AnimationContext>,
    /// Tinted template image cache: (image handle, tint bits).
    pub tint_cache: HashMap<(u64, u32), coregraphics::CGImage>,
    /// Alert buttons: view -> (alert, action handle).
    pub alert_buttons: HashMap<ViewId, (AlertId, u64)>,
    /// Bar item hit regions from the last layout, per bar view.
    pub bar_item_rects: HashMap<ViewId, Vec<(u64, CGRect)>>,
    /// Tab item hit regions from the last layout.
    pub tab_item_rects: HashMap<ViewId, Vec<(usize, CGRect)>>,
    /// Standalone UIResponder objects.
    pub responder_objects: HashMap<u64, ResponderState>,
    /// UIScene / UIWindowScene objects.
    pub scenes: HashMap<u64, SceneState>,
    /// UIAppearance proxies.
    pub appearance_proxies: HashMap<u64, AppearanceProxy>,
    /// Recorded appearance setters per class name.
    pub appearance_records: HashMap<String, Vec<(String, Vec<DispatchArg>)>>,
    /// UIMotionEffect objects.
    pub motion_effects: HashMap<u64, MotionEffectState>,
    /// The default window scene handle, created on demand.
    pub default_scene: u64,
}

/// A standalone UIResponder object.
#[derive(Debug, Clone, Default)]
pub struct ResponderState {
    pub is_first_responder: bool,
    pub input_view: ObjRef,
    pub input_accessory_view: ObjRef,
    pub a11y: AccessibilityProps,
}

/// UIScene / UIWindowScene state.
#[derive(Debug, Clone, Default)]
pub struct SceneState {
    pub activation_state: i64,
    pub windows: Vec<u64>,
    pub delegate: ObjRef,
    pub session: u64,
    pub title: String,
    pub subtitle: String,
    pub interface_orientation: i64,
    pub trait_collection: u64,
    pub size_restrictions: u64,
    pub windowing_behaviors: u64,
}

/// A UIAppearance proxy: setters sent to it record for the
/// target class.
#[derive(Debug, Clone, Default)]
pub struct AppearanceProxy {
    pub class_name: String,
    pub containment: Vec<String>,
    pub trait_collection: u64,
}

/// UIMotionEffect state.
#[derive(Debug, Clone, Default)]
pub struct MotionEffectState {
    pub key_path: String,
    pub effect_type: i64,
    pub minimum: f64,
    pub maximum: f64,
    pub group_effects: Vec<u64>,
}

impl Wave2State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queue(&mut self, event: Wave2Event) {
        self.pending_events.push(event);
    }
}

/// UIAccessibility property storage shared by views and
/// standalone responders.
#[derive(Debug, Clone, Default)]
pub struct AccessibilityProps {
    pub label: String,
    pub value: String,
    pub hint: String,
    pub identifier: String,
    pub language: String,
    pub traits: u64,
    pub is_element: bool,
    pub elements_hidden: bool,
    pub view_is_modal: bool,
    pub group_children: bool,
    pub custom_actions: Vec<u64>,
    pub custom_rotors: Vec<u64>,
    pub ignores_invert_colors: bool,
    pub responds_to_user_interaction: bool,
    pub container: u64,
    pub frame: CGRect,
    pub activation_point: (f32, f32),
    pub path: u64,
    pub textual_context: String,
    pub user_input_labels: Vec<String>,
    pub attributed_label: Option<Vec<AttrRun>>,
    pub attributed_value: Option<Vec<AttrRun>>,
    pub attributed_hint: Option<Vec<AttrRun>>,
    pub navigation_style: i64,
    pub direct_touch_options: u64,
    pub custom_content: Vec<u64>,
    pub elements: Vec<u64>,
    pub header_elements: Vec<u64>,
}

/// Extended UIView properties.
#[derive(Debug, Clone)]
pub struct ViewExt {
    pub transform: [f64; 6],
    pub tint_color: Option<CGColor>,
    pub content_mode: i64,
    pub clips_to_bounds: bool,
    pub opaque: bool,
    pub autoresizing_mask: u64,
    pub autoresizes_subviews: bool,
    pub layout_margins: (f32, f32, f32, f32),
    pub directional_margins: (f32, f32, f32, f32),
    pub translates_autoresizing: bool,
    pub needs_layout: bool,
    pub needs_display: bool,
    pub multiple_touch: bool,
    pub exclusive_touch: bool,
    pub semantic_content: i64,
    pub override_style: i64,
    pub gestures: Vec<u64>,
    pub interactions: Vec<u64>,
    pub constraints: Vec<u64>,
    pub guides: Vec<u64>,
    pub background_pattern: u64,
    pub restoration_id: String,
    pub restoration_class: String,
    pub input_view: ObjRef,
    pub input_accessory_view: ObjRef,
    pub last_super_size: (f32, f32),
    pub ambiguous: bool,
    pub a11y: AccessibilityProps,
    pub focus_group: String,
    pub last_animation: Option<(f64, f64, u64)>,
    pub hugging_h: f32,
    pub hugging_v: f32,
    pub compression_h: f32,
    pub compression_v: f32,
    /// Pixels a guest `drawRect:` produced, drawn in place
    /// of class content.
    pub draw_cache: Option<coregraphics::CGImage>,
    pub draw_cache_scale: f32,
    pub motion_effects: Vec<u64>,
}

impl Default for ViewExt {
    fn default() -> Self {
        Self {
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            tint_color: None,
            content_mode: 0,
            clips_to_bounds: false,
            opaque: true,
            autoresizing_mask: 0,
            autoresizes_subviews: true,
            layout_margins: (8.0, 8.0, 8.0, 8.0),
            directional_margins: (8.0, 8.0, 8.0, 8.0),
            translates_autoresizing: true,
            needs_layout: false,
            needs_display: false,
            multiple_touch: false,
            exclusive_touch: false,
            semantic_content: 0,
            override_style: 0,
            gestures: Vec::new(),
            interactions: Vec::new(),
            constraints: Vec::new(),
            guides: Vec::new(),
            background_pattern: 0,
            restoration_id: String::new(),
            restoration_class: String::new(),
            input_view: ObjRef::default(),
            input_accessory_view: ObjRef::default(),
            last_super_size: (0.0, 0.0),
            ambiguous: false,
            a11y: AccessibilityProps::default(),
            focus_group: String::new(),
            last_animation: None,
            hugging_h: 250.0,
            hugging_v: 250.0,
            compression_h: 750.0,
            compression_v: 750.0,
            draw_cache: None,
            draw_cache_scale: 1.0,
            motion_effects: Vec::new(),
        }
    }
}

/// Extended UILabel properties.
#[derive(Debug, Clone)]
pub struct LabelExt {
    pub line_break_mode: i64,
    pub adjusts_font_size: bool,
    pub minimum_scale_factor: f32,
    pub highlighted: bool,
    pub highlighted_text_color: Option<CGColor>,
    pub shadow_color: Option<CGColor>,
    pub shadow_offset: (f32, f32),
    pub attributed: Option<Vec<AttrRun>>,
    pub preferred_max_layout_width: f32,
    pub baseline_adjustment: i64,
    pub enabled: bool,
    pub allows_tightening: bool,
}

impl Default for LabelExt {
    fn default() -> Self {
        Self {
            line_break_mode: 4,
            adjusts_font_size: false,
            minimum_scale_factor: 0.0,
            highlighted: false,
            highlighted_text_color: None,
            shadow_color: None,
            shadow_offset: (0.0, -1.0),
            attributed: None,
            preferred_max_layout_width: 0.0,
            baseline_adjustment: 0,
            enabled: true,
            allows_tightening: false,
        }
    }
}

/// Extended UIButton properties: per-state content.
#[derive(Debug, Clone, Default)]
pub struct ButtonExt {
    pub button_type: i64,
    pub titles: HashMap<u64, String>,
    pub title_colors: HashMap<u64, CGColor>,
    pub title_shadow_colors: HashMap<u64, CGColor>,
    pub images: HashMap<u64, u64>,
    pub background_images: HashMap<u64, u64>,
    pub attributed_titles: HashMap<u64, Vec<AttrRun>>,
    pub content_insets: (f32, f32, f32, f32),
    pub title_insets: (f32, f32, f32, f32),
    pub image_insets: (f32, f32, f32, f32),
    pub adjusts_highlighted: bool,
    pub adjusts_disabled: bool,
    pub shows_touch: bool,
    pub reverses_shadow: bool,
    pub title_label: Option<ViewId>,
    pub image_view: Option<ViewId>,
    pub configuration: u64,
    pub menu: u64,
    pub shows_menu_primary: bool,
    pub changes_selection: bool,
    pub title: String,
    pub image: Option<u64>,
    pub background_image: Option<u64>,
    pub config_base_bg: Option<CGColor>,
    pub config_base_fg: Option<CGColor>,
    pub config_corner_style: i64,
    pub config_image_padding: f32,
}

/// Extended UIControl properties.
#[derive(Debug, Clone)]
pub struct ControlExt {
    pub enabled: bool,
    pub selected: bool,
    pub highlighted: bool,
    pub content_horizontal: i64,
    pub content_vertical: i64,
    pub targets: Vec<ButtonTarget>,
    pub actions: Vec<(u64, u64)>,
    pub tracking: bool,
    pub touch_inside: bool,
}

impl Default for ControlExt {
    fn default() -> Self {
        Self {
            enabled: true,
            selected: false,
            highlighted: false,
            content_horizontal: 0,
            content_vertical: 0,
            targets: Vec::new(),
            actions: Vec::new(),
            tracking: false,
            touch_inside: false,
        }
    }
}

/// Extended UIScrollView properties.
#[derive(Debug, Clone)]
pub struct ScrollExt {
    pub delegate: u64,
    pub content_inset: (f32, f32, f32, f32),
    pub bounces: bool,
    pub always_bounce_vertical: bool,
    pub always_bounce_horizontal: bool,
    pub paging: bool,
    pub scroll_enabled: bool,
    pub shows_vertical: bool,
    pub shows_horizontal: bool,
    pub indicator_style: i64,
    pub zoom: f32,
    pub minimum_zoom: f32,
    pub maximum_zoom: f32,
    pub bounces_zoom: bool,
    pub deceleration: f32,
    pub pan_gesture: Option<u64>,
    pub pinch_gesture: Option<u64>,
    pub dragging: bool,
    pub tracking: bool,
    pub decelerating: bool,
    pub zooming: bool,
    pub keyboard_dismiss: i64,
    pub refresh_control: Option<ViewId>,
    pub behavior: i64,
    pub directional_lock: bool,
    pub delays_content: bool,
    pub can_cancel_content: bool,
    pub drag_start_offset: (f32, f32),
    pub drag_start_point: (f32, f32),
    pub last_move_ms: u64,
    pub velocity: (f32, f32),
    pub explicit_content_size: bool,
    pub vertical_indicator_insets: (f32, f32, f32, f32),
    pub horizontal_indicator_insets: (f32, f32, f32, f32),
    pub adjusts_insets: bool,
    pub index_display_mode: i64,
    pub index_bg: Option<CGColor>,
    pub index_tracking_bg: Option<CGColor>,
    pub scrolls_to_top: bool,
}

impl Default for ScrollExt {
    fn default() -> Self {
        Self {
            delegate: 0,
            content_inset: (0.0, 0.0, 0.0, 0.0),
            bounces: true,
            always_bounce_vertical: false,
            always_bounce_horizontal: false,
            paging: false,
            scroll_enabled: true,
            shows_vertical: true,
            shows_horizontal: true,
            indicator_style: 0,
            zoom: 1.0,
            minimum_zoom: 1.0,
            maximum_zoom: 1.0,
            bounces_zoom: true,
            deceleration: 0.998,
            pan_gesture: None,
            pinch_gesture: None,
            dragging: false,
            tracking: false,
            decelerating: false,
            zooming: false,
            keyboard_dismiss: 0,
            refresh_control: None,
            behavior: 0,
            directional_lock: false,
            delays_content: true,
            can_cancel_content: true,
            drag_start_offset: (0.0, 0.0),
            drag_start_point: (0.0, 0.0),
            last_move_ms: 0,
            velocity: (0.0, 0.0),
            explicit_content_size: false,
            vertical_indicator_insets: (0.0, 0.0, 0.0, 0.0),
            horizontal_indicator_insets: (0.0, 0.0, 0.0, 0.0),
            adjusts_insets: true,
            index_display_mode: 0,
            index_bg: None,
            index_tracking_bg: None,
            scrolls_to_top: true,
        }
    }
}

/// A materialized table or collection cell.
#[derive(Debug, Clone, Copy)]
pub struct CellRef {
    pub view: ViewId,
    pub guest_addr: u64,
}

/// Extended UITableView properties. Counts and heights come
/// from the guest data source through the bridge; the host
/// `sections` model stays the data source for host-created
/// tables.
#[derive(Debug, Clone)]
pub struct TableExt {
    pub data_source: u64,
    pub delegate: u64,
    pub prefetch_source: u64,
    pub prefetching: bool,
    pub style: i64,
    pub separator_style: i64,
    pub separator_color: CGColor,
    pub separator_inset: (f32, f32, f32, f32),
    pub separator_effect: u64,
    pub row_height: f32,
    pub estimated_row_height: f32,
    pub section_header_height: f32,
    pub section_footer_height: f32,
    pub estimated_header_height: f32,
    pub estimated_footer_height: f32,
    pub header_heights: HashMap<usize, f32>,
    pub footer_heights: HashMap<usize, f32>,
    pub header_views: HashMap<usize, ViewId>,
    pub footer_views: HashMap<usize, ViewId>,
    pub table_header_view: Option<ViewId>,
    pub table_footer_view: Option<ViewId>,
    pub background_view: Option<ViewId>,
    pub allows_selection: bool,
    pub allows_multiple: bool,
    pub allows_selection_editing: bool,
    pub allows_multiple_editing: bool,
    pub selected_rows: Vec<(usize, usize)>,
    pub counts: Vec<usize>,
    pub row_heights: HashMap<(usize, usize), f32>,
    pub cells: HashMap<(usize, usize), CellRef>,
    pub cell_classes: HashMap<String, String>,
    pub header_classes: HashMap<String, String>,
    pub reuse_pool: HashMap<String, Vec<CellRef>>,
    pub header_pool: HashMap<String, Vec<CellRef>>,
    pub updating: bool,
    pub pending_ops: Vec<TableOp>,
    pub editing: bool,
    pub index_min_display: i64,
    pub index_color: Option<CGColor>,
    pub index_bg: Option<CGColor>,
    pub index_tracking_bg: Option<CGColor>,
    pub drag_delegate: u64,
    pub drop_delegate: u64,
    pub section_index_titles: Vec<String>,
    pub highlighted_row: Option<(usize, usize)>,
}

impl Default for TableExt {
    fn default() -> Self {
        Self {
            data_source: 0,
            delegate: 0,
            prefetch_source: 0,
            prefetching: true,
            style: 0,
            separator_style: 1,
            separator_color: CGColor::new(0.78, 0.78, 0.80, 1.0),
            separator_inset: (0.0, 15.0, 0.0, 0.0),
            separator_effect: 0,
            row_height: 44.0,
            estimated_row_height: 0.0,
            section_header_height: -1.0,
            section_footer_height: -1.0,
            estimated_header_height: 0.0,
            estimated_footer_height: 0.0,
            header_heights: HashMap::new(),
            footer_heights: HashMap::new(),
            header_views: HashMap::new(),
            footer_views: HashMap::new(),
            table_header_view: None,
            table_footer_view: None,
            background_view: None,
            allows_selection: true,
            allows_multiple: false,
            allows_selection_editing: false,
            allows_multiple_editing: false,
            selected_rows: Vec::new(),
            counts: Vec::new(),
            row_heights: HashMap::new(),
            cells: HashMap::new(),
            cell_classes: HashMap::new(),
            header_classes: HashMap::new(),
            reuse_pool: HashMap::new(),
            header_pool: HashMap::new(),
            updating: false,
            pending_ops: Vec::new(),
            editing: false,
            index_min_display: 0,
            index_color: None,
            index_bg: None,
            index_tracking_bg: None,
            drag_delegate: 0,
            drop_delegate: 0,
            section_index_titles: Vec::new(),
            highlighted_row: None,
        }
    }
}

/// One batched table update between beginUpdates/endUpdates.
#[derive(Debug, Clone)]
pub enum TableOp {
    InsertRows(Vec<(usize, usize)>),
    DeleteRows(Vec<(usize, usize)>),
    ReloadRows(Vec<(usize, usize)>),
    MoveRow((usize, usize), (usize, usize)),
    InsertSections(Vec<usize>),
    DeleteSections(Vec<usize>),
    ReloadSections(Vec<usize>),
    MoveSection(usize, usize),
}

/// Extended UICollectionView properties.
#[derive(Debug, Clone)]
pub struct CollectionExt {
    pub data_source: u64,
    pub delegate: u64,
    pub prefetch_source: u64,
    pub prefetching: bool,
    pub layout: Option<u64>,
    pub background_view: Option<ViewId>,
    pub allows_selection: bool,
    pub allows_multiple: bool,
    pub selected_items: Vec<(usize, usize)>,
    pub counts: Vec<usize>,
    pub item_sizes: HashMap<(usize, usize), CGSize>,
    pub cells: HashMap<(usize, usize), CellRef>,
    pub supplementary: HashMap<(String, usize, usize), CellRef>,
    pub cell_classes: HashMap<String, String>,
    pub supplementary_classes: HashMap<String, String>,
    pub reuse_pool: HashMap<String, Vec<CellRef>>,
    pub supplementary_pool: HashMap<String, Vec<CellRef>>,
    pub pending_ops: Vec<CollectionOp>,
    pub drag_delegate: u64,
    pub drop_delegate: u64,
    pub highlighted_item: Option<(usize, usize)>,
}

impl Default for CollectionExt {
    fn default() -> Self {
        Self {
            data_source: 0,
            delegate: 0,
            prefetch_source: 0,
            prefetching: true,
            layout: None,
            background_view: None,
            allows_selection: true,
            allows_multiple: false,
            selected_items: Vec::new(),
            counts: Vec::new(),
            item_sizes: HashMap::new(),
            cells: HashMap::new(),
            supplementary: HashMap::new(),
            cell_classes: HashMap::new(),
            supplementary_classes: HashMap::new(),
            reuse_pool: HashMap::new(),
            supplementary_pool: HashMap::new(),
            pending_ops: Vec::new(),
            drag_delegate: 0,
            drop_delegate: 0,
            highlighted_item: None,
        }
    }
}

/// One batched collection update.
#[derive(Debug, Clone)]
pub enum CollectionOp {
    InsertItems(Vec<(usize, usize)>),
    DeleteItems(Vec<(usize, usize)>),
    ReloadItems(Vec<(usize, usize)>),
    MoveItem((usize, usize), (usize, usize)),
    InsertSections(Vec<usize>),
    DeleteSections(Vec<usize>),
    ReloadSections(Vec<usize>),
    MoveSection(usize, usize),
}

/// Extended cell properties (table and collection cells).
#[derive(Debug, Clone, Default)]
pub struct CellExt {
    pub reuse_identifier: String,
    pub cell_style: i64,
    pub content_view: Option<ViewId>,
    pub text_label: Option<ViewId>,
    pub detail_label: Option<ViewId>,
    pub image_view: Option<ViewId>,
    pub accessory_type: i64,
    pub accessory_view: Option<ViewId>,
    pub editing_accessory_type: i64,
    pub editing_accessory_view: Option<ViewId>,
    pub selection_style: i64,
    pub selected: bool,
    pub highlighted: bool,
    pub indentation_level: i64,
    pub indentation_width: f32,
    pub separator_inset: (f32, f32, f32, f32),
    pub background_view: Option<ViewId>,
    pub selected_background_view: Option<ViewId>,
    pub multiple_selection_background: Option<ViewId>,
    pub editing: bool,
    pub shows_reorder: bool,
    pub should_indent: bool,
    pub focus_style: i64,
    pub guest_addr: u64,
    pub index_path: Option<(usize, usize)>,
    pub content_configuration: u64,
    pub background_configuration: u64,
}

/// Extended UIImageView properties.
#[derive(Debug, Clone, Default)]
pub struct ImageViewExt {
    pub image: u64,
    pub highlighted_image: u64,
    pub highlighted: bool,
    pub animation_images: Vec<u64>,
    pub highlighted_animation_images: Vec<u64>,
    pub animation_duration: f64,
    pub animation_repeat_count: i64,
    pub animating: bool,
    pub animation_started_ms: u64,
    pub adjusts_image_size_for_accessibility: bool,
}

/// Extended UIStackView properties.
#[derive(Debug, Clone, Default)]
pub struct StackExt {
    pub distribution: i64,
    pub alignment: i64,
    pub custom_spacing: HashMap<ViewId, f32>,
    pub baseline_relative: bool,
    pub margins_relative: bool,
}

/// Extended UITextField properties.
#[derive(Debug, Clone)]
pub struct TextFieldExt {
    pub delegate: u64,
    pub font: CGFont,
    pub font_size: f32,
    pub font_handle: u64,
    pub text: String,
    pub placeholder: String,
    pub selected_range: (usize, usize),
    pub text_color: CGColor,
    pub alignment: i64,
    pub border_style: i64,
    pub keyboard_type: i64,
    pub return_key_type: i64,
    pub autocapitalization: i64,
    pub autocorrection: i64,
    pub spell_checking: i64,
    pub secure_entry: bool,
    pub clear_button_mode: i64,
    pub clears_on_begin: bool,
    pub adjusts_font: bool,
    pub minimum_font_size: f32,
    pub left_view: Option<ViewId>,
    pub left_view_mode: i64,
    pub right_view: Option<ViewId>,
    pub right_view_mode: i64,
    pub input_view: ObjRef,
    pub input_accessory_view: ObjRef,
    pub attributed_text: Option<Vec<AttrRun>>,
    pub attributed_placeholder: Option<Vec<AttrRun>>,
    pub typing_attributes: Vec<(String, AttrValue)>,
    pub allows_editing_attrs: bool,
    pub text_content_type: String,
    pub enables_return_key: bool,
    pub keyboard_appearance: i64,
}

impl Default for TextFieldExt {
    fn default() -> Self {
        Self {
            delegate: 0,
            font: CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false),
            font_size: 17.0,
            font_handle: 0,
            text: String::new(),
            placeholder: String::new(),
            selected_range: (0, 0),
            text_color: CGColor::black(),
            alignment: 0,
            border_style: 0,
            keyboard_type: 0,
            return_key_type: 0,
            autocapitalization: 2,
            autocorrection: 0,
            spell_checking: 0,
            secure_entry: false,
            clear_button_mode: 0,
            clears_on_begin: false,
            adjusts_font: false,
            minimum_font_size: 0.0,
            left_view: None,
            left_view_mode: 0,
            right_view: None,
            right_view_mode: 0,
            input_view: ObjRef::default(),
            input_accessory_view: ObjRef::default(),
            attributed_text: None,
            attributed_placeholder: None,
            typing_attributes: Vec::new(),
            allows_editing_attrs: false,
            text_content_type: String::new(),
            enables_return_key: false,
            keyboard_appearance: 0,
        }
    }
}

/// Extended UITextView properties.
#[derive(Debug, Clone)]
pub struct TextViewExt {
    pub delegate: u64,
    pub font: CGFont,
    pub font_size: f32,
    pub font_handle: u64,
    pub text: String,
    pub selected_range: (usize, usize),
    pub text_color: CGColor,
    pub alignment: i64,
    pub editable: bool,
    pub selectable: bool,
    pub data_detector: u64,
    pub link_attributes: Vec<(String, AttrValue)>,
    pub typing_attributes: Vec<(String, AttrValue)>,
    pub text_container_inset: (f32, f32, f32, f32),
    pub allows_editing_attrs: bool,
    pub clears_on_insertion: bool,
    pub input_view: ObjRef,
    pub input_accessory_view: ObjRef,
    pub attributed_text: Option<Vec<AttrRun>>,
    pub text_content_type: String,
    pub keyboard_type: i64,
    pub return_key_type: i64,
    pub autocapitalization: i64,
    pub autocorrection: i64,
    pub spell_checking: i64,
    pub secure_entry: bool,
    pub enables_return_key: bool,
    pub keyboard_appearance: i64,
    pub text_storage: u64,
    pub layout_manager: u64,
    pub text_container: u64,
    pub text_layout_manager: u64,
    pub text_content_storage: u64,
}

impl Default for TextViewExt {
    fn default() -> Self {
        Self {
            delegate: 0,
            font: CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false),
            font_size: 12.0,
            font_handle: 0,
            text: String::new(),
            selected_range: (0, 0),
            text_color: CGColor::black(),
            alignment: 0,
            editable: true,
            selectable: true,
            data_detector: 0,
            link_attributes: Vec::new(),
            typing_attributes: Vec::new(),
            text_container_inset: (8.0, 0.0, 8.0, 0.0),
            allows_editing_attrs: false,
            clears_on_insertion: false,
            input_view: ObjRef::default(),
            input_accessory_view: ObjRef::default(),
            attributed_text: None,
            text_content_type: String::new(),
            keyboard_type: 0,
            return_key_type: 0,
            autocapitalization: 2,
            autocorrection: 0,
            spell_checking: 0,
            secure_entry: false,
            enables_return_key: false,
            keyboard_appearance: 0,
            text_storage: 0,
            layout_manager: 0,
            text_container: 0,
            text_layout_manager: 0,
            text_content_storage: 0,
        }
    }
}

/// Extended UISearchBar properties.
#[derive(Debug, Clone, Default)]
pub struct SearchBarExt {
    pub delegate: u64,
    pub bar_style: i64,
    pub bar_tint: Option<CGColor>,
    pub tint_color: Option<CGColor>,
    pub shows_cancel: bool,
    pub shows_bookmark: bool,
    pub shows_scope_bar: bool,
    pub shows_results: bool,
    pub results_selected: bool,
    pub prompt: Option<String>,
    pub text_field: ViewId,
    pub cancel_button: ViewId,
    pub segmented: ViewId,
    pub scope_titles: Vec<String>,
    pub selected_scope: i64,
    pub translucent: bool,
    pub search_bar_style: i64,
    pub keyboard_type: i64,
    pub return_key_type: i64,
    pub autocapitalization: i64,
    pub autocorrection: i64,
    pub spell_checking: i64,
    pub secure_entry: bool,
    pub enables_return_key: bool,
    pub keyboard_appearance: i64,
    pub text_content_type: String,
}

/// Extended UINavigationBar properties.
#[derive(Debug, Clone, Default)]
pub struct NavBarExt {
    pub standard_appearance: u64,
    pub scroll_edge_appearance: u64,
    pub compact_appearance: u64,
    pub compact_scroll_edge_appearance: u64,
    pub tint_color: Option<CGColor>,
    pub bar_tint_color: Option<CGColor>,
    pub title_attributes: Vec<(String, AttrValue)>,
    pub large_title_attributes: Vec<(String, AttrValue)>,
    pub back_indicator_image: u64,
    pub back_indicator_mask: u64,
    pub items_stack: Vec<u64>,
    pub delegate: ObjRef,
    pub is_translucent: bool,
    pub bar_style: i64,
    pub shadow_image: u64,
    pub background_images: HashMap<i64, u64>,
    pub title_vertical_adjustments: HashMap<i64, f32>,
}

/// Extended UITabBar properties.
#[derive(Debug, Clone, Default)]
pub struct TabBarExt {
    pub standard_appearance: u64,
    pub scroll_edge_appearance: u64,
    pub tint_color: Option<CGColor>,
    pub bar_tint_color: Option<CGColor>,
    pub unselected_tint_color: Option<CGColor>,
    pub is_translucent: bool,
    pub bar_style: i64,
    pub delegate: ObjRef,
    pub item_handles: Vec<u64>,
    pub background_image: u64,
    pub shadow_image: u64,
    pub selection_indicator_image: u64,
    pub item_positioning: i64,
    pub item_width: f32,
    pub item_spacing: f32,
    pub customizing: bool,
}

/// Extended UIToolbar properties.
#[derive(Debug, Clone, Default)]
pub struct ToolbarExt {
    pub standard_appearance: u64,
    pub scroll_edge_appearance: u64,
    pub compact_appearance: u64,
    pub compact_scroll_edge_appearance: u64,
    pub tint_color: Option<CGColor>,
    pub bar_tint_color: Option<CGColor>,
    pub item_handles: Vec<u64>,
    pub delegate: ObjRef,
    pub background_images: HashMap<(i64, i64), u64>,
    pub shadow_images: HashMap<i64, u64>,
}

/// Extended UIActivityIndicatorView properties.
#[derive(Debug, Clone, Default)]
pub struct IndicatorExt {
    pub style: i64,
    pub animating: bool,
    pub hides_when_stopped: bool,
    pub color: Option<CGColor>,
}

/// Extended UIProgressView properties.
#[derive(Debug, Clone, Default)]
pub struct ProgressExt {
    pub style: i64,
    pub progress: f32,
    pub progress_tint: Option<CGColor>,
    pub track_tint: Option<CGColor>,
    pub progress_image: Option<u64>,
    pub track_image: Option<u64>,
    pub observed_progress: u64,
}

/// Extended UIPageControl properties.
#[derive(Debug, Clone, Default)]
pub struct PageExt {
    pub number_of_pages: i64,
    pub current_page: i64,
    pub hides_for_single: bool,
    pub page_tint: Option<CGColor>,
    pub current_tint: Option<CGColor>,
    pub defers: bool,
    pub background_style: i64,
}

/// Extended UISegmentedControl properties.
#[derive(Debug, Clone, Default)]
pub struct SegmentedExt {
    pub segments: Vec<Segment>,
    pub selected: i64,
    pub widths: Vec<f32>,
    pub images: Vec<u64>,
    pub offsets: Vec<(f32, f32)>,
    pub enabled_segments: Vec<bool>,
    pub momentary: bool,
    pub apportions: bool,
    pub background_images: HashMap<(u64, i64), u64>,
    pub divider_images: HashMap<(u64, u64, i64), u64>,
    pub title_attributes: HashMap<u64, Vec<(String, AttrValue)>>,
    pub selected_tint: Option<CGColor>,
    pub tint_color: Option<CGColor>,
}

/// Extended UISlider properties.
#[derive(Debug, Clone, Default)]
pub struct SliderExt {
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub continuous: bool,
    pub minimum_image: Option<u64>,
    pub maximum_image: Option<u64>,
    pub minimum_tint: Option<CGColor>,
    pub maximum_tint: Option<CGColor>,
    pub thumb_tint: Option<CGColor>,
    pub minimum_track_images: HashMap<u64, u64>,
    pub maximum_track_images: HashMap<u64, u64>,
    pub thumb_images: HashMap<u64, u64>,
}

/// Extended UISwitch properties.
#[derive(Debug, Clone, Default)]
pub struct SwitchExt {
    pub on: bool,
    pub on_tint: Option<CGColor>,
    pub thumb_tint: Option<CGColor>,
    pub tint_color: Option<CGColor>,
    pub on_image: Option<u64>,
    pub off_image: Option<u64>,
    pub preferred_style: i64,
}

/// Extended UIStepper properties.
#[derive(Debug, Clone, Default)]
pub struct StepperExt {
    pub value: f64,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub wraps: bool,
    pub autorepeat: bool,
    pub continuous: bool,
    pub increment_images: HashMap<u64, u64>,
    pub decrement_images: HashMap<u64, u64>,
    pub background_images: HashMap<u64, u64>,
    pub divider_images: HashMap<(u64, u64), u64>,
    pub tint_color: Option<CGColor>,
    pub held_since_ms: u64,
    pub held_direction: i32,
}

/// Extended UIPickerView properties.
#[derive(Debug, Clone, Default)]
pub struct PickerExt {
    pub data_source: u64,
    pub delegate: u64,
    pub shows_indicator: bool,
    pub component_counts: Vec<usize>,
    pub selected: Vec<i64>,
    pub component_widths: Vec<f32>,
    pub row_heights: Vec<f32>,
    pub titles: Vec<Vec<String>>,
}

/// Extended UIDatePicker properties.
#[derive(Debug, Clone)]
pub struct DateExt {
    pub mode: i64,
    pub date: i64,
    pub minimum: Option<i64>,
    pub maximum: Option<i64>,
    pub calendar: u64,
    pub locale: u64,
    pub time_zone: u64,
    pub minute_interval: i64,
    pub count_down: f64,
    pub preferred_style: i64,
    pub compact_style: i64,
}

impl Default for DateExt {
    fn default() -> Self {
        Self {
            mode: 1,
            date: 946_684_800,
            minimum: None,
            maximum: None,
            calendar: 0,
            locale: 0,
            time_zone: 0,
            minute_interval: 1,
            count_down: 0.0,
            preferred_style: 0,
            compact_style: 0,
        }
    }
}

/// Extended UIViewController properties.
#[derive(Debug, Clone)]
pub struct ControllerExt {
    pub title: String,
    pub nav_item: u64,
    pub tab_item: u64,
    pub parent: Option<ControllerId>,
    pub children: Vec<ControllerId>,
    pub presenting: Option<ControllerId>,
    pub presented: Option<ControllerId>,
    pub modal_style: i64,
    pub transition_style: i64,
    pub defines_presentation_context: bool,
    pub provides_presentation_context_style: bool,
    pub modal_in_popover: bool,
    pub is_modal_in_presentation: bool,
    pub popover_controller: u64,
    pub editing: bool,
    pub edit_button_item: u64,
    pub toolbar_items: Vec<u64>,
    pub hides_bottom_bar_when_pushed: bool,
    pub extended_layout_opaque_bars: bool,
    pub edges_for_extended_layout: u64,
    pub additional_safe_area_insets: (f32, f32, f32, f32),
    pub override_style: i64,
    pub status_bar_style: i64,
    pub status_bar_hidden: bool,
    pub status_bar_animation: i64,
    pub supported_orientations: u64,
    pub preferred_orientation: i64,
    pub should_autorotate: bool,
    pub home_indicator_hidden: bool,
    pub screen_edges_deferring: u64,
    pub preferred_content_size: (f32, f32),
    pub being_presented: bool,
    pub being_dismissed: bool,
    pub moving_to_parent: bool,
    pub moving_from_parent: bool,
    pub appearance_depth: i32,
    pub nib_name: String,
    pub restoration_id: String,
    pub restoration_class: String,
    pub misc_delegate: ObjRef,
    pub user_activity: ObjRef,
    pub search_controller: u64,
    pub search_item: u64,
    pub content_unavailable_configuration: u64,
    pub view_loaded_flag: bool,
    pub wants_full_screen_layout: bool,
    pub modal_transition_captures_status_bar: bool,
    pub trait_overrides: Vec<(String, i64)>,
}

impl Default for ControllerExt {
    fn default() -> Self {
        Self {
            title: String::new(),
            nav_item: 0,
            tab_item: 0,
            parent: None,
            children: Vec::new(),
            presenting: None,
            presented: None,
            modal_style: -2,
            transition_style: 0,
            defines_presentation_context: false,
            provides_presentation_context_style: false,
            modal_in_popover: false,
            is_modal_in_presentation: false,
            popover_controller: 0,
            editing: false,
            edit_button_item: 0,
            toolbar_items: Vec::new(),
            hides_bottom_bar_when_pushed: false,
            extended_layout_opaque_bars: false,
            edges_for_extended_layout: 15,
            additional_safe_area_insets: (0.0, 0.0, 0.0, 0.0),
            override_style: 0,
            status_bar_style: 0,
            status_bar_hidden: false,
            status_bar_animation: 0,
            supported_orientations: 2,
            preferred_orientation: 1,
            should_autorotate: true,
            home_indicator_hidden: false,
            screen_edges_deferring: 0,
            preferred_content_size: (0.0, 0.0),
            being_presented: false,
            being_dismissed: false,
            moving_to_parent: false,
            moving_from_parent: false,
            appearance_depth: 0,
            nib_name: String::new(),
            restoration_id: String::new(),
            restoration_class: String::new(),
            misc_delegate: ObjRef::default(),
            user_activity: ObjRef::default(),
            search_controller: 0,
            search_item: 0,
            content_unavailable_configuration: 0,
            view_loaded_flag: false,
            wants_full_screen_layout: false,
            modal_transition_captures_status_bar: false,
            trait_overrides: Vec::new(),
        }
    }
}

/// Extended UINavigationController properties.
#[derive(Debug, Clone, Default)]
pub struct NavExt {
    pub nav_bar: Option<ViewId>,
    pub toolbar: Option<ViewId>,
    pub container: Option<ViewId>,
    pub content: Option<ViewId>,
    pub delegate: ObjRef,
    pub nav_bar_hidden: bool,
    pub toolbar_hidden: bool,
    pub hides_bars_on_swipe: bool,
    pub hides_bars_on_tap: bool,
    pub hides_bars_when_keyboard: bool,
    pub hides_bars_when_vertically_compact: bool,
    pub interactive_pop_gesture: u64,
    pub bar_hide_on_swipe_gesture: u64,
    pub bar_tap_gesture: u64,
}

/// Extended UITabBarController properties.
#[derive(Debug, Clone, Default)]
pub struct TabExt {
    pub tab_bar: Option<ViewId>,
    pub container: Option<ViewId>,
    pub content: Option<ViewId>,
    pub delegate: ObjRef,
    pub customizable: Vec<ControllerId>,
    pub more_nav_controller: Option<ControllerId>,
}

/// Extended UISplitViewController properties.
#[derive(Debug, Clone, Default)]
pub struct SplitExt {
    pub container: Option<ViewId>,
    pub delegate: ObjRef,
    pub preferred_display_mode: i64,
    pub preferred_split_behavior: i64,
    pub presents_with_gesture: bool,
    pub primary_column_width_fraction: f64,
    pub minimum_primary_column_width: f64,
    pub maximum_primary_column_width: f64,
    pub primary_column_width: f64,
    pub supplementary_column_width_fraction: f64,
    pub minimum_supplementary_column_width: f64,
    pub maximum_supplementary_column_width: f64,
    pub supplementary_column_width: f64,
    pub style: i64,
    pub supplementary: Option<ControllerId>,
    pub compact: Option<ControllerId>,
    pub shows_secondary_only_button: bool,
}

/// Extended UIPageViewController properties.
#[derive(Debug, Clone, Default)]
pub struct PageControllerExt {
    pub container: Option<ViewId>,
    pub data_source: ObjRef,
    pub delegate: ObjRef,
    pub spine_location: i64,
    pub is_double_sided: bool,
    pub gesture_handles: Vec<u64>,
}

/// Extended UISearchController properties.
#[derive(Debug, Clone, Default)]
pub struct SearchControllerExt {
    pub search_bar: Option<ViewId>,
    pub results_updater: ObjRef,
    pub delegate: ObjRef,
    pub results_controller: Option<ControllerId>,
    pub obscures_background: bool,
    pub hides_nav_bar: bool,
    pub auto_shows_cancel: bool,
    pub shows_scope_bar: bool,
    pub scope_button_titles: Vec<String>,
}

/// Extended UIActivityViewController properties.
#[derive(Debug, Clone, Default)]
pub struct ActivityExt {
    pub items: Vec<ObjRef>,
    pub activities: Vec<ObjRef>,
    pub excluded_types: Vec<String>,
    pub completion_block: u64,
    pub popover_controller: u64,
    pub items_configuration: u64,
}

/// Extended UIDocumentPickerViewController properties.
#[derive(Debug, Clone, Default)]
pub struct DocPickerExt {
    pub delegate: ObjRef,
    pub content_types: Vec<String>,
    pub allows_multiple: bool,
    pub directory_url: String,
    pub should_show_file_extensions: bool,
}

/// Extended UIImagePickerController properties.
#[derive(Debug, Clone, Default)]
pub struct ImagePickerExt {
    pub delegate: ObjRef,
    pub source_type: i64,
    pub media_types: Vec<String>,
    pub allows_editing: bool,
    pub video_quality: i64,
    pub video_maximum_duration: f64,
    pub shows_camera_controls: bool,
    pub camera_overlay_view: Option<ViewId>,
    pub camera_view_transform: [f64; 6],
    pub camera_device: i64,
    pub camera_flash_mode: i64,
    pub camera_capture_mode: i64,
    pub image_export_preset: i64,
    pub picked_image: u64,
}

/// Extended UIAlertController properties.
#[derive(Debug, Clone, Default)]
pub struct AlertExt {
    pub action_handles: Vec<u64>,
    pub preferred_action: u64,
    pub text_fields: Vec<ViewId>,
    pub card_view: Option<ViewId>,
    pub dim_view: Option<ViewId>,
    pub presenting: Option<ControllerId>,
}

/// Extended UIPopoverPresentationController properties.
#[derive(Debug, Clone, Default)]
pub struct PopoverExt {
    pub delegate: ObjRef,
    pub bar_button_item: u64,
    pub passthrough_views: Vec<ViewId>,
    pub background_color: Option<CGColor>,
    pub layout_margins: (f32, f32, f32, f32),
    pub can_overlap_source: bool,
    pub popover_background_view_class: String,
    pub card_view: Option<ViewId>,
}

/// UISheetPresentationController state.
#[derive(Debug, Clone, Default)]
pub struct SheetState {
    pub owner: Option<ControllerId>,
    pub detents: Vec<u64>,
    pub selected_detent: u64,
    pub largest_undimmed: u64,
    pub prefers_grabber: bool,
    pub prefers_scrolling_expands: bool,
    pub width_follows_content: bool,
    pub corner_radius: f32,
}

/// A sheet detent: kind 0 medium, 1 large, 2 custom height,
/// 3 custom fraction.
#[derive(Debug, Clone, Default)]
pub struct DetentState {
    pub kind: i64,
    pub identifier: String,
    pub height: f32,
    pub fraction: f32,
    pub resolver_block: u64,
}

/// A UIActivity object.
#[derive(Debug, Clone, Default)]
pub struct ActivityObjectState {
    pub activity_type: String,
    pub title: String,
    pub image: u64,
    pub category: i64,
    pub items: Vec<ObjRef>,
}

/// A UIVisualEffect: kind 0 blur, 1 vibrancy, 2 glass.
#[derive(Debug, Clone, Default)]
pub struct EffectState {
    pub kind: i64,
    pub style: i64,
    pub tint: Option<CGColor>,
}

/// A UIViewPropertyAnimator.
#[derive(Debug, Clone, Default)]
pub struct AnimatorState {
    pub duration: f64,
    pub delay: f64,
    pub curve: i64,
    pub damping: f64,
    pub state: i64,
    pub animations: Vec<u64>,
    pub completions: Vec<u64>,
    pub fraction: f64,
    pub reversed: bool,
    pub scrubs_linearly: bool,
    pub user_interaction: bool,
    pub pauses_on_completion: bool,
    pub running: bool,
}

/// A UIPrintFormatter.
#[derive(Debug, Clone, Default)]
pub struct FormatterState {
    pub kind: i64,
    pub text: String,
    pub font_handle: u64,
    pub color: Option<CGColor>,
    pub alignment: i64,
    pub view: u64,
    pub content_insets: (f32, f32, f32, f32),
    pub maximum_content_width: f32,
    pub maximum_content_height: f32,
    pub start_page: i64,
    pub per_page_content_insets: (f32, f32, f32, f32),
}

/// UIDocumentInteractionController extension state.
#[derive(Debug, Clone, Default)]
pub struct DocInteractionState {
    pub delegate: ObjRef,
    pub uti: String,
    pub annotation: String,
}

/// A UIApplicationShortcutItem.
#[derive(Debug, Clone, Default)]
pub struct ShortcutItemState {
    pub item_type: String,
    pub title: String,
    pub subtitle: String,
    pub icon: u64,
}

/// A UIGraphics renderer (image or PDF).
#[derive(Debug, Clone, Default)]
pub struct RendererState {
    /// 0 image, 1 PDF.
    pub kind: i64,
    pub size: (f32, f32),
    pub scale: f32,
    pub opaque: bool,
}

/// A UIAccessibilityElement object.
#[derive(Debug, Clone, Default)]
pub struct AccessibilityElementState {
    pub container: u64,
    pub frame: CGRect,
    pub label: String,
    pub value: String,
    pub traits: u64,
    pub hint: String,
    pub identifier: String,
    pub language: String,
    pub custom_actions: Vec<u64>,
}

/// A UIAccessibilityCustomAction.
#[derive(Debug, Clone, Default)]
pub struct AccessibilityActionState {
    pub name: String,
    pub target: ObjRef,
    pub action: String,
    pub handler_block: u64,
}

/// Extended UIRefreshControl properties.
#[derive(Debug, Clone, Default)]
pub struct RefreshExt {
    pub refreshing: bool,
    pub attributed_title: Option<Vec<AttrRun>>,
    pub tint_color: Option<CGColor>,
}

/// UINavigationItem state.
#[derive(Debug, Clone, Default)]
pub struct NavItemState {
    pub title: String,
    pub title_view: Option<ViewId>,
    pub prompt: String,
    pub back_button_title: String,
    pub back_bar_button_item: u64,
    pub left_items: Vec<u64>,
    pub right_items: Vec<u64>,
    pub left_supplements_back: bool,
    pub hides_back_button: bool,
    pub large_title_display_mode: i64,
    pub search_controller: u64,
    pub hides_search_bar_when_scrolling: bool,
    pub style: i64,
    pub title_menu_provider: u64,
    pub compact_appearance: u64,
    pub standard_appearance: u64,
    pub scroll_edge_appearance: u64,
    pub owner: Option<ControllerId>,
}

/// Extended UIBarButtonItem properties.
#[derive(Debug, Clone, Default)]
pub struct BarItemExt {
    pub target: ObjRef,
    pub action: String,
    pub image: u64,
    pub landscape_image: u64,
    pub custom_view: Option<ViewId>,
    pub menu: ObjRef,
    pub primary_action: ObjRef,
    pub tint_color: Option<CGColor>,
    pub possible_titles: Vec<String>,
    pub changes_selection_as_primary: bool,
    pub hides_shared_background: bool,
    pub style: i64,
    pub selected: bool,
    pub hidden: bool,
    pub badge: String,
    pub accessibility_label: String,
    pub title_attributes: HashMap<i64, Vec<(String, AttrValue)>>,
    pub background_images: HashMap<(i64, i64), u64>,
}

/// Extended UITabBarItem properties.
#[derive(Debug, Clone, Default)]
pub struct TabItemExt {
    pub image: u64,
    pub selected_image: u64,
    pub badge_color: Option<CGColor>,
    pub badge_attributes: Vec<(String, AttrValue)>,
    pub enabled: bool,
    pub tag: i64,
    pub title_position_adjustment: (f32, f32),
    pub image_insets: (f32, f32, f32, f32),
    pub landscape_image: u64,
    pub landscape_insets: (f32, f32, f32, f32),
    pub scroll_edge_appearance: u64,
    pub standard_appearance: u64,
    pub title_attributes: HashMap<i64, Vec<(String, AttrValue)>>,
}

/// UIBarAppearance family state.
#[derive(Debug, Clone, Default)]
pub struct AppearanceState {
    /// 0 bar, 1 navigation, 2 tab, 3 toolbar.
    pub kind: i64,
    pub background_color: Option<CGColor>,
    pub background_effect: u64,
    pub background_image: u64,
    pub background_image_content_mode: i64,
    pub shadow_color: Option<CGColor>,
    pub shadow_image: u64,
    pub title_attributes: Vec<(String, AttrValue)>,
    pub large_title_attributes: Vec<(String, AttrValue)>,
    pub button_appearance: u64,
    pub back_button_appearance: u64,
    pub done_button_appearance: u64,
    pub stacked_selected_title: Vec<(String, AttrValue)>,
    pub stacked_unselected_title: Vec<(String, AttrValue)>,
    pub stacked_selected_icon_color: Option<CGColor>,
    pub stacked_unselected_icon_color: Option<CGColor>,
    pub inline_selected_title: Vec<(String, AttrValue)>,
    pub inline_unselected_title: Vec<(String, AttrValue)>,
    pub compact_selected_title: Vec<(String, AttrValue)>,
    pub compact_unselected_title: Vec<(String, AttrValue)>,
    pub selection_indicator_image: u64,
    pub selection_indicator_tint_color: Option<CGColor>,
    /// Tab item appearances by layout (stacked/inline/compact).
    pub stacked_item: u64,
    pub inline_item: u64,
    pub compact_item: u64,
    /// Bar button state appearances.
    pub normal_state: u64,
    pub highlighted_state: u64,
    pub disabled_state: u64,
    pub focused_state: u64,
    /// Tab item selected/unselected state appearances.
    pub selected_state: u64,
    pub unselected_state: u64,
    /// Icon color for tab item state appearances.
    pub icon_color: Option<CGColor>,
    pub badge_attributes: Vec<(String, AttrValue)>,
    pub badge_background: Option<CGColor>,
}

/// Extended UIColor state: the dark-appearance variant, the
/// color space the components were given in, a pattern image.
#[derive(Debug, Clone, Default)]
pub struct ColorExt {
    pub dark: Option<CGColor>,
    /// 0 sRGB, 1 Display P3, 2 gray.
    pub space: i64,
    pub pattern_image: u64,
    pub dynamic_block: u64,
}

/// UIFontDescriptor state.
#[derive(Debug, Clone)]
pub struct DescriptorState {
    pub name: String,
    pub family: String,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub mono: bool,
    pub mono_digits: bool,
    pub traits: u64,
    pub attributes: Vec<(String, AttrValue)>,
}

impl Default for DescriptorState {
    fn default() -> Self {
        Self {
            name: String::new(),
            family: String::new(),
            size: 0.0,
            weight: 0.0,
            italic: false,
            mono: false,
            mono_digits: false,
            traits: 0,
            attributes: Vec::new(),
        }
    }
}

/// UIImage state.
#[derive(Debug, Clone)]
pub struct ImageState {
    pub image: coregraphics::CGImage,
    pub scale: f32,
    pub orientation: i64,
    pub rendering_mode: i64,
    pub cap_insets: (f32, f32, f32, f32),
    pub resizing_mode: i64,
    pub alignment_insets: (f32, f32, f32, f32),
    pub symbol: Option<SymbolSpec>,
    pub tint: Option<CGColor>,
    pub name: String,
}

/// An SF Symbol rendering spec: name plus configuration.
#[derive(Debug, Clone)]
pub struct SymbolSpec {
    pub name: String,
    pub point_size: f32,
    pub weight: f64,
    pub scale: i64,
}

/// UIImageSymbolConfiguration state.
#[derive(Debug, Clone)]
pub struct SymbolConfig {
    pub point_size: f32,
    pub weight: f64,
    pub scale: i64,
    pub font_handle: u64,
    pub text_style: String,
}

impl Default for SymbolConfig {
    fn default() -> Self {
        Self {
            point_size: 17.0,
            weight: 0.0,
            scale: 1,
            font_handle: 0,
            text_style: String::new(),
        }
    }
}

/// Extended UIGestureRecognizer properties.
#[derive(Debug, Clone)]
pub struct GestureExt {
    pub targets: Vec<(ObjRef, String)>,
    pub delegate: ObjRef,
    pub enabled: bool,
    pub cancels_touches: bool,
    pub delays_began: bool,
    pub delays_ended: bool,
    pub requires_exclusive: bool,
    pub name: String,
    pub fail_requirements: Vec<u64>,
    pub touch_count: usize,
    pub location: (f32, f32),
    pub start_location: (f32, f32),
    pub start_ms: u64,
    pub last_ms: u64,
    pub tap_count: u32,
    pub number_of_touches_required: i64,
    pub minimum_touches: i64,
    pub maximum_touches: i64,
    pub minimum_press_duration: f64,
    pub allowable_movement: f32,
    pub direction: u64,
    pub edges: u64,
    pub velocity: (f32, f32),
    pub last_location: (f32, f32),
    pub button_mask: u64,
    pub allowed_touch_types: Vec<i64>,
    pub allowed_press_types: Vec<i64>,
    pub view_handle: u64,
    pub state: i64,
    pub scale: f64,
    pub rotation: f64,
    pub translation: (f32, f32),
    /// Per-update scale/rotation deltas (pinch/rotation
    /// velocity; the two-touch feed carries no timestamps).
    pub scale_velocity: f64,
    pub rotation_velocity: f64,
    /// Snapshot captured when the recognizer fired, so the
    /// bridge can sync guest state after the live state has
    /// already reset to possible.
    pub fired_state: i64,
    pub fired_translation: (f32, f32),
    pub fired_velocity: (f32, f32),
    pub fired_scale: f64,
    pub fired_rotation: f64,
    pub fired_scale_velocity: f64,
    pub fired_rotation_velocity: f64,
    pub fired_location: (f32, f32),
    pub fired_touch_count: usize,
    /// Millisecond time of the last completed tap, for the
    /// double-tap failure window.
    pub last_tap_ms: u64,
    /// Whether this sequence already delivered a began
    /// fire (continuous recognizers report began once,
    /// then changed).
    pub begun_fired: bool,
}

impl Default for GestureExt {
    fn default() -> Self {
        Self {
            targets: Vec::new(),
            delegate: ObjRef::default(),
            enabled: true,
            cancels_touches: true,
            delays_began: false,
            delays_ended: true,
            requires_exclusive: false,
            name: String::new(),
            fail_requirements: Vec::new(),
            touch_count: 0,
            location: (0.0, 0.0),
            start_location: (0.0, 0.0),
            start_ms: 0,
            last_ms: 0,
            tap_count: 0,
            number_of_touches_required: 1,
            minimum_touches: 1,
            maximum_touches: 0,
            minimum_press_duration: 0.5,
            allowable_movement: 10.0,
            direction: 0,
            edges: 0,
            velocity: (0.0, 0.0),
            last_location: (0.0, 0.0),
            button_mask: 0,
            allowed_touch_types: Vec::new(),
            allowed_press_types: Vec::new(),
            view_handle: 0,
            state: 0,
            scale: 1.0,
            rotation: 0.0,
            scale_velocity: 0.0,
            rotation_velocity: 0.0,
            fired_state: 0,
            fired_translation: (0.0, 0.0),
            fired_velocity: (0.0, 0.0),
            fired_scale: 1.0,
            fired_rotation: 0.0,
            fired_scale_velocity: 0.0,
            fired_rotation_velocity: 0.0,
            fired_location: (0.0, 0.0),
            fired_touch_count: 0,
            last_tap_ms: 0,
            begun_fired: false,
            translation: (0.0, 0.0),
        }
    }
}

/// One end of a constraint: a view or guide plus an attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorOwner {
    View(ViewId),
    Guide(u64),
    Controller(ControllerId),
}

/// NSLayoutAnchor state.
#[derive(Debug, Clone, Copy)]
pub struct AnchorState {
    pub owner: AnchorOwner,
    /// NSLayoutAttribute raw value.
    pub attribute: i64,
}

/// NSLayoutConstraint state.
#[derive(Debug, Clone)]
pub struct ConstraintState {
    pub first: AnchorState,
    /// NSLayoutRelation: -1 less, 0 equal, 1 greater.
    pub relation: i64,
    pub second: Option<AnchorState>,
    pub multiplier: f64,
    pub constant: f64,
    pub priority: f32,
    pub active: bool,
    pub identifier: String,
}

/// UILayoutGuide state.
#[derive(Debug, Clone, Default)]
pub struct GuideState {
    pub owning_view: Option<ViewId>,
    pub identifier: String,
    pub frame: CGRect,
}

/// A collection layout object (flow or compositional).
#[derive(Debug, Clone)]
pub struct LayoutState {
    pub kind: LayoutKind,
    pub scroll_direction: i64,
    pub section_inset: (f32, f32, f32, f32),
    pub item_size: CGSize,
    pub estimated_item_size: CGSize,
    pub minimum_interitem_spacing: f32,
    pub minimum_line_spacing: f32,
    pub header_reference_size: CGSize,
    pub footer_reference_size: CGSize,
    pub section_headers_pin: bool,
    pub section_footers_pin: bool,
    pub section: u64,
    pub collection: ViewId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutKind {
    Flow,
    Compositional,
    Custom,
}

impl Default for LayoutState {
    fn default() -> Self {
        Self {
            kind: LayoutKind::Flow,
            scroll_direction: 0,
            section_inset: (0.0, 0.0, 0.0, 0.0),
            item_size: CGSize::new(50.0, 50.0),
            estimated_item_size: CGSize::new(-1.0, -1.0),
            minimum_interitem_spacing: 10.0,
            minimum_line_spacing: 10.0,
            header_reference_size: CGSize::new(0.0, 0.0),
            footer_reference_size: CGSize::new(0.0, 0.0),
            section_headers_pin: false,
            section_footers_pin: false,
            section: 0,
            collection: ViewId(0),
        }
    }
}

/// NSCollectionLayout* object state.
#[derive(Debug, Clone)]
pub enum LayoutObjectState {
    Dimension { kind: i64, value: f32 },
    Size { width: u64, height: u64 },
    Item { size: u64, insets: (f32, f32, f32, f32), supplementary: Vec<u64> },
    Group {
        direction: i64,
        size: u64,
        items: Vec<u64>,
        count: i64,
        spacing: u64,
        insets: (f32, f32, f32, f32),
    },
    Section {
        group: u64,
        insets: (f32, f32, f32, f32),
        spacing: f32,
        supplementary: Vec<u64>,
        decoration: Vec<u64>,
        orthogonal: i64,
    },
    Supplementary { size: u64, kind: String, alignment: i64, offsets: (f32, f32) },
    Anchor { edges: u64, offset: (f32, f32) },
    Spacing { kind: i64, value: f32 },
    EdgeSpacing { leading: u64, top: u64, trailing: u64, bottom: u64 },
    Attributes { index_path: (i64, i64), frame: CGRect, alpha: f32, z_index: i64 },
}

/// UICollectionViewLayoutAttributes state.
#[derive(Debug, Clone, Default)]
pub struct LayoutAttrState {
    pub kind: String,
    pub section: usize,
    pub item: usize,
    pub frame: CGRect,
    pub center: coregraphics::CGPoint,
    pub size: CGSize,
    pub transform: [f64; 6],
    pub transform3d: [f32; 16],
    pub alpha: f32,
    pub z_index: i64,
    pub hidden: bool,
}

/// UICollectionViewLayoutInvalidationContext state.
#[derive(Debug, Clone, Default)]
pub struct InvalidationState {
    pub invalidate_everything: bool,
    pub invalidate_counts: bool,
    pub invalidated_items: Vec<(usize, usize)>,
    pub invalidated_supplementary: Vec<(String, usize, usize)>,
    pub invalidated_decoration: Vec<(String, usize, usize)>,
    pub content_offset_adjustment: coregraphics::CGPoint,
    pub content_size_adjustment: CGSize,
}

/// One segment of a segmented control.
#[derive(Debug, Clone, Default)]
pub struct Segment {
    pub title: Option<String>,
    pub image: Option<u64>,
    pub width: f32,
    pub enabled: bool,
    pub content_offset: (f32, f32),
}

/// UIButtonConfiguration state.
#[derive(Debug, Clone, Default)]
pub struct ButtonConfigState {
    pub title: Option<String>,
    pub attributed_title: Option<Vec<AttrRun>>,
    pub image: Option<u64>,
    pub base_background_color: Option<CGColor>,
    pub base_foreground_color: Option<CGColor>,
    pub corner_style: i64,
    pub image_padding: f32,
    pub content_insets: (f32, f32, f32, f32),
}

/// UIListContentConfiguration state.
#[derive(Debug, Clone, Default)]
pub struct ListContentState {
    pub text: Option<String>,
    pub secondary_text: Option<String>,
    pub image: Option<u64>,
}

/// UICellConfigurationState state.
#[derive(Debug, Clone, Default)]
pub struct CellConfigState {
    pub selected: bool,
    pub highlighted: bool,
    pub disabled: bool,
    pub focused: bool,
    pub editing: bool,
    pub swiped: bool,
}

/// UIAlertAction state.
#[derive(Debug, Clone, Default)]
pub struct AlertActionState {
    pub title: String,
    pub style: i64,
    pub enabled: bool,
    pub handler_block: u64,
    pub image: u64,
    pub title_text_color: Option<CGColor>,
}

/// UIMenuElement family state.
#[derive(Debug, Clone, Default)]
pub struct MenuElementState {
    /// 0 action, 1 menu, 2 deferred, 3 command, 4 key command.
    pub kind: i64,
    pub title: String,
    pub subtitle: String,
    pub image: u64,
    pub identifier: String,
    pub attributes: u64,
    pub state: i64,
    pub children: Vec<u64>,
    pub handler_block: u64,
    pub provider_block: u64,
    pub discoverability: String,
    pub options: u64,
    pub input: String,
    pub modifier_flags: u64,
    pub action: String,
    pub target: ObjRef,
}

/// UITraitCollection object state.
#[derive(Debug, Clone)]
pub struct TraitState {
    pub style: i64,
    pub horizontal_size: i64,
    pub vertical_size: i64,
    pub display_scale: f64,
    pub idiom: i64,
    pub layout_direction: i64,
    pub content_size_category: String,
    pub accessibility_contrast: i64,
    pub legibility_weight: i64,
    pub interface_level: i64,
    pub force_touch: i64,
    pub display_gamut: i64,
    pub active_appearance: i64,
}

impl Default for TraitState {
    fn default() -> Self {
        Self {
            style: 0,
            horizontal_size: 0,
            vertical_size: 0,
            display_scale: 3.0,
            idiom: 0,
            layout_direction: 0,
            content_size_category: "UICTContentSizeCategoryL".to_string(),
            accessibility_contrast: 0,
            legibility_weight: 0,
            interface_level: 0,
            force_touch: 0,
            display_gamut: 0,
            active_appearance: 0,
        }
    }
}

/// UIPasteboard state.
#[derive(Debug, Clone, Default)]
pub struct PasteboardState {
    pub name: String,
    pub items: Vec<PasteboardItem>,
    pub persistent: bool,
    pub change_count: i64,
}

/// One pasteboard item.
#[derive(Debug, Clone, Default)]
pub struct PasteboardItem {
    pub string: Option<String>,
    pub image: u64,
    pub url: String,
    pub color: u64,
    pub data: HashMap<String, Vec<u8>>,
}

/// UIBezierPath state.
#[derive(Debug, Clone)]
pub struct PathState {
    pub path: coregraphics::path::CGPath,
    pub line_width: f32,
    pub line_cap: i64,
    pub line_join: i64,
    pub miter_limit: f32,
    pub flatness: f32,
    pub even_odd: bool,
    pub dash: Vec<f32>,
    pub dash_phase: f32,
}

impl Default for PathState {
    fn default() -> Self {
        Self {
            path: coregraphics::path::CGPath::new(),
            line_width: 1.0,
            line_cap: 0,
            line_join: 0,
            miter_limit: 10.0,
            flatness: 0.6,
            even_odd: false,
            dash: Vec::new(),
            dash_phase: 0.0,
        }
    }
}

/// UITouch state.
#[derive(Debug, Clone, Default)]
pub struct TouchState {
    pub phase: i64,
    pub tap_count: i64,
    pub timestamp: f64,
    pub view: Option<ViewId>,
    pub window: Option<ViewId>,
    pub location: (f32, f32),
    pub previous_location: (f32, f32),
    pub touch_type: i64,
    pub major_radius: f64,
    pub gesture_handles: Vec<u64>,
}

/// UIEvent state.
#[derive(Debug, Clone, Default)]
pub struct EventState {
    pub event_type: i64,
    pub subtype: i64,
    pub timestamp: f64,
    pub touch_handles: Vec<u64>,
    pub press_handles: Vec<u64>,
    pub button_mask: u64,
    pub modifier_flags: u64,
}

/// UIPrintInfo state.
#[derive(Debug, Clone, Default)]
pub struct PrintInfoState {
    pub owner: u64,
    pub job_name: String,
    pub output_type: i64,
    pub orientation: i64,
    pub duplex: i64,
    pub printer_id: String,
}

/// UIApplication state.
#[derive(Debug, Clone)]
pub struct AppState {
    pub state: i64,
    pub delegate: ObjRef,
    pub badge: i64,
    pub status_bar_style: i64,
    pub status_bar_hidden: bool,
    pub status_bar_orientation: i64,
    pub network_indicator: bool,
    pub idle_timer_disabled: bool,
    pub background_tasks: HashMap<u64, u64>,
    pub next_task_id: u64,
    pub registered_remote: bool,
    pub min_fetch_interval: f64,
    pub shortcut_items: Vec<u64>,
    pub opened_urls: Vec<String>,
    pub ignoring_events: bool,
    pub animations_enabled: bool,
    pub exclusive_touch: bool,
    pub shake_to_edit: bool,
    pub background_refresh_status: i64,
    pub content_size_category: String,
    pub layout_direction: i64,
    pub supports_multiple_scenes: bool,
    pub vendor_identifier: String,
    pub bundle_schemes: Vec<String>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            state: 0,
            delegate: ObjRef::default(),
            badge: 0,
            status_bar_style: 0,
            status_bar_hidden: false,
            status_bar_orientation: 1,
            network_indicator: false,
            idle_timer_disabled: false,
            background_tasks: HashMap::new(),
            next_task_id: 1,
            registered_remote: false,
            min_fetch_interval: -1.0,
            shortcut_items: Vec::new(),
            opened_urls: Vec::new(),
            ignoring_events: false,
            animations_enabled: true,
            exclusive_touch: false,
            shake_to_edit: true,
            background_refresh_status: 2,
            content_size_category: "UICTContentSizeCategoryL".to_string(),
            layout_direction: 0,
            supports_multiple_scenes: false,
            vendor_identifier: String::new(),
            bundle_schemes: Vec::new(),
        }
    }
}

/// UIDevice state.
#[derive(Debug, Clone, Default)]
pub struct DeviceState {
    pub battery_monitoring: bool,
    pub orientation: i64,
    pub proximity_monitoring: bool,
    pub proximity_state: bool,
    pub generating_orientation: bool,
}

/// UIScreen state.
#[derive(Debug, Clone)]
pub struct ScreenState {
    pub brightness: f64,
    pub captured: bool,
    pub wants_dimming: bool,
    pub overscan: i64,
    pub maximum_frames_per_second: i64,
}

impl Default for ScreenState {
    fn default() -> Self {
        Self {
            brightness: 0.5,
            captured: false,
            wants_dimming: false,
            overscan: 0,
            maximum_frames_per_second: 60,
        }
    }
}

/// Accessibility feature settings (the UIAccessibility*
/// function family reads these).
#[derive(Debug, Clone, Default)]
pub struct AccessibilitySettings {
    pub voice_over: bool,
    pub bold_text: bool,
    pub darker_colors: bool,
    pub grayscale: bool,
    pub invert_colors: bool,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub button_shapes: bool,
    pub differentiate_without_color: bool,
    pub shake_to_undo: bool,
    pub closed_captioning: bool,
    pub mono_audio: bool,
    pub speak_screen: bool,
    pub speak_selection: bool,
    pub assistive_touch: bool,
    pub guided_access: bool,
    pub switch_control: bool,
    pub on_off_labels: bool,
    pub video_autoplay: bool,
    pub prefers_cross_fade: bool,
}

/// A PDF context under construction: pages rasterize into
/// contexts, then embed as image XObjects on finalize.
#[derive(Debug)]
pub struct PdfState {
    pub pages: Vec<CGContext>,
    pub current: Option<CGContext>,
    pub page_size: (f32, f32),
    pub to_file: String,
    pub data_target: u64,
    pub destinations: Vec<(String, f32, f32)>,
}

/// The in-flight touch sequence.
#[derive(Debug, Clone)]
pub struct TouchTracking {
    pub hit_view: Option<ViewId>,
    pub start_point: (f32, f32),
    pub last_point: (f32, f32),
    pub start_ms: u64,
    pub touch_handle: u64,
    pub event_handle: u64,
    pub tap_count: u32,
    pub scroll_view: Option<ViewId>,
    pub control_view: Option<ViewId>,
    pub long_press_fired: bool,
}

/// A beginAnimations/commitAnimations context.
#[derive(Debug, Clone, Default)]
pub struct AnimationContext {
    pub identifier: String,
    pub duration: f64,
    pub delay: f64,
    pub delegate: ObjRef,
    pub did_stop: String,
    pub will_start: String,
    pub curve: i64,
    pub repeat_count: f32,
    pub autoreverses: bool,
    pub begins_from_current: bool,
}

/// Methods Wave 2 declares per class. Every entry must
/// dispatch to real behavior (the honesty audit enforces
/// it). Type encodings use the arm64 conventions: CGFloat
/// is `d`, NSInteger `q`, NSUInteger `Q`, BOOL `B`.
pub fn declared_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    text::declared_methods(class)
        .into_iter()
        .chain(controls::declared_methods(class))
        .chain(containers::declared_methods(class))
        .chain(misc::declared_methods(class))
        .chain(declared_core_methods(class))
        .collect()
}

/// Core view/controller/window declarations.
fn declared_core_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    match class {
        "UIResponder" => vec![
            ("nextResponder", "@@:"),
            ("canBecomeFirstResponder", "B@:"),
            ("becomeFirstResponder", "B@:"),
            ("canResignFirstResponder", "B@:"),
            ("resignFirstResponder", "B@:"),
            ("isFirstResponder", "B@:"),
            ("inputView", "@@:"),
            ("inputAccessoryView", "@@:"),
            ("inputAssistantItem", "@@:"),
            ("undoManager", "@@:"),
            ("touchesBegan:withEvent:", "v@:@@"),
            ("touchesMoved:withEvent:", "v@:@@"),
            ("touchesEnded:withEvent:", "v@:@@"),
            ("touchesCancelled:withEvent:", "v@:@@"),
            ("touchesEstimatedPropertiesUpdated:", "v@:@"),
            ("motionBegan:withEvent:", "v@:q@"),
            ("motionEnded:withEvent:", "v@:q@"),
            ("motionCancelled:withEvent:", "v@:q@"),
            ("pressesBegan:withEvent:", "v@:@@"),
            ("pressesChanged:withEvent:", "v@:@@"),
            ("pressesEnded:withEvent:", "v@:@@"),
            ("pressesCancelled:withEvent:", "v@:@@"),
            ("remoteControlReceivedWithEvent:", "v@:@"),
            ("targetForAction:withSender:", "@@::@"),
            ("canPerformAction:withSender:", "B@::@"),
            ("buildMenuWithBuilder:", "v@:@"),
            ("validateCommand:", "v@:@"),
            ("reloadInputViews", "v@:"),
            ("textInputContextIdentifier", "@@:"),
            ("textInputMode", "@@:"),
            ("hasText", "B@:"),
            ("insertText:", "v@:@"),
            ("deleteBackward", "v@:"),
            ("accessibilityActivate", "B@:"),
            ("accessibilityIncrement", "v@:"),
            ("accessibilityDecrement", "v@:"),
            ("accessibilityScroll:", "B@:q"),
            ("accessibilityPerformEscape", "B@:"),
            ("accessibilityPerformMagicTap", "B@:"),
            ("accessibilityElementCount", "q@:"),
            ("accessibilityElementAtIndex:", "@@:q"),
            ("indexOfAccessibilityElement:", "q@:@"),
            ("accessibilityLabel", "@@:"),
            ("setAccessibilityLabel:", "v@:@"),
            ("accessibilityValue", "@@:"),
            ("setAccessibilityValue:", "v@:@"),
            ("accessibilityHint", "@@:"),
            ("setAccessibilityHint:", "v@:@"),
            ("accessibilityIdentifier", "@@:"),
            ("setAccessibilityIdentifier:", "v@:@"),
            ("isAccessibilityElement", "B@:"),
            ("setIsAccessibilityElement:", "v@:B"),
            ("accessibilityTraits", "Q@:"),
            ("setAccessibilityTraits:", "v@:Q"),
            ("accessibilityElementsHidden", "B@:"),
            ("setAccessibilityElementsHidden:", "v@:B"),
            ("accessibilityViewIsModal", "B@:"),
            ("setAccessibilityViewIsModal:", "v@:B"),
            ("shouldGroupAccessibilityChildren", "B@:"),
            ("setShouldGroupAccessibilityChildren:", "v@:B"),
            ("accessibilityCustomActions", "@@:"),
            ("setAccessibilityCustomActions:", "v@:@"),
            ("accessibilityCustomRotors", "@@:"),
            ("setAccessibilityCustomRotors:", "v@:@"),
            ("accessibilityIgnoresInvertColors", "B@:"),
            ("setAccessibilityIgnoresInvertColors:", "v@:B"),
            ("accessibilityRespondsToUserInteraction", "B@:"),
            ("accessibilityContainer", "@@:"),
            ("setAccessibilityContainer:", "v@:@"),
            ("accessibilityFrame", "{CGRect}@:"),
            ("setAccessibilityFrame:", "v@:{CGRect}"),
            ("accessibilityActivationPoint", "{CGPoint}@:"),
            ("setAccessibilityActivationPoint:", "v@:{CGPoint}"),
            ("accessibilityPath", "@@:"),
            ("setAccessibilityPath:", "v@:@"),
            ("accessibilityLanguage", "@@:"),
            ("setAccessibilityLanguage:", "v@:@"),
            ("accessibilityTextualContext", "@@:"),
            ("setAccessibilityTextualContext:", "v@:@"),
            ("accessibilityUserInputLabels", "@@:"),
            ("setAccessibilityUserInputLabels:", "v@:@"),
            ("accessibilityAttributedLabel", "@@:"),
            ("setAccessibilityAttributedLabel:", "v@:@"),
            ("accessibilityAttributedValue", "@@:"),
            ("setAccessibilityAttributedValue:", "v@:@"),
            ("accessibilityAttributedHint", "@@:"),
            ("setAccessibilityAttributedHint:", "v@:@"),
            ("accessibilityNavigationStyle", "q@:"),
            ("setAccessibilityNavigationStyle:", "v@:q"),
            ("accessibilityDirectTouchOptions", "Q@:"),
            ("setAccessibilityDirectTouchOptions:", "v@:Q"),
            ("accessibilityCustomContent", "@@:"),
            ("setAccessibilityCustomContent:", "v@:@"),
            ("accessibilityElements", "@@:"),
            ("setAccessibilityElements:", "v@:@"),
            ("accessibilityHeaderElements", "@@:"),
            ("setAccessibilityHeaderElements:", "v@:@"),
        ],
        "UIView" => vec![
            ("initWithCoder:", "@@:@"),
            ("setBounds:", "v@:{CGRect}"),
            ("setCenter:", "v@:{CGPoint}"),
            ("center", "{CGPoint}@:"),
            ("setTransform:", "v@:{CGAffineTransform}"),
            ("transform", "{CGAffineTransform}@:"),
            ("insertSubview:atIndex:", "v@:@q"),
            ("insertSubview:belowSubview:", "v@:@@"),
            ("insertSubview:aboveSubview:", "v@:@@"),
            ("exchangeSubviewAtIndex:withSubviewAtIndex:", "v@:qq"),
            ("bringSubviewToFront:", "v@:@"),
            ("sendSubviewToBack:", "v@:@"),
            ("removeFromSuperview", "v@:"),
            ("subviews", "@@:"),
            ("superview", "@@:"),
            ("window", "@@:"),
            ("isDescendantOfView:", "B@:@"),
            ("viewWithTag:", "@@:q"),
            ("didAddSubview:", "v@:@"),
            ("willRemoveSubview:", "v@:@"),
            ("willMoveToSuperview:", "v@:@"),
            ("didMoveToSuperview", "v@:"),
            ("willMoveToWindow:", "v@:@"),
            ("didMoveToWindow", "v@:"),
            ("isHidden", "B@:"),
            ("setOpaque:", "v@:B"),
            ("isOpaque", "B@:"),
            ("setClipsToBounds:", "v@:B"),
            ("clipsToBounds", "B@:"),
            ("setContentMode:", "v@:q"),
            ("contentMode", "q@:"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
            ("setTintAdjustmentMode:", "v@:q"),
            ("tintAdjustmentMode", "q@:"),
            ("setUserInteractionEnabled:", "v@:B"),
            ("isUserInteractionEnabled", "B@:"),
            ("setMultipleTouchEnabled:", "v@:B"),
            ("isMultipleTouchEnabled", "B@:"),
            ("setExclusiveTouch:", "v@:B"),
            ("isExclusiveTouch", "B@:"),
            ("setSemanticContentAttribute:", "v@:q"),
            ("semanticContentAttribute", "q@:"),
            ("effectiveUserInterfaceLayoutDirection", "q@:"),
            ("setNeedsDisplay", "v@:"),
            ("setNeedsDisplayInRect:", "v@:{CGRect}"),
            ("drawRect:", "v@:{CGRect}"),
            ("drawRect:forViewPrintFormatter:", "v@:{CGRect}@"),
            ("drawViewHierarchyInRect:afterScreenUpdates:", "B@:{CGRect}B"),
            ("snapshotViewAfterScreenUpdates:", "@@:B"),
            ("resizableSnapshotViewFromRect:afterScreenUpdates:withCapInsets:", "@@:{CGRect}B{UIEdgeInsets}"),
            ("setContentScaleFactor:", "v@:d"),
            ("contentScaleFactor", "d@:"),
            ("setClearsContextBeforeDrawing:", "v@:B"),
            ("clearsContextBeforeDrawing", "B@:"),
            ("layer", "@@:"),
            ("setContentStretch:", "v@:{CGRect}"),
            ("contentStretch", "{CGRect}@:"),
            ("setContentCompressionResistancePriority:forAxis:", "v@:fq"),
            ("contentCompressionResistancePriorityForAxis:", "f@:q"),
            ("setContentHuggingPriority:forAxis:", "v@:fq"),
            ("contentHuggingPriorityForAxis:", "f@:q"),
            ("intrinsicContentSize", "{CGSize}@:"),
            ("sizeThatFits:", "{CGSize}@:{CGSize}"),
            ("sizeToFit", "v@:"),
            ("systemLayoutSizeFittingSize:", "{CGSize}@:{CGSize}"),
            ("systemLayoutSizeFittingSize:withHorizontalFittingPriority:verticalFittingPriority:", "{CGSize}@:{CGSize}ff"),
            ("invalidateIntrinsicContentSize", "v@:"),
            ("setAutoresizesSubviews:", "v@:B"),
            ("autoresizesSubviews", "B@:"),
            ("setAutoresizingMask:", "v@:Q"),
            ("autoresizingMask", "Q@:"),
            ("layoutSubviews", "v@:"),
            ("setNeedsLayout", "v@:"),
            ("layoutIfNeeded", "v@:"),
            ("layoutMargins", "{UIEdgeInsets}@:"),
            ("setLayoutMargins:", "v@:{UIEdgeInsets}"),
            ("directionalLayoutMargins", "{NSDirectionalEdgeInsets}@:"),
            ("setDirectionalLayoutMargins:", "v@:{NSDirectionalEdgeInsets}"),
            ("preservesSuperviewLayoutMargins", "B@:"),
            ("setPreservesSuperviewLayoutMargins:", "v@:B"),
            ("insetsLayoutMarginsFromSafeArea", "B@:"),
            ("setInsetsLayoutMarginsFromSafeArea:", "v@:B"),
            ("safeAreaInsets", "{UIEdgeInsets}@:"),
            ("safeAreaLayoutGuide", "@@:"),
            ("layoutMarginsGuide", "@@:"),
            ("readableContentGuide", "@@:"),
            ("addLayoutGuide:", "v@:@"),
            ("removeLayoutGuide:", "v@:@"),
            ("layoutGuides", "@@:"),
            ("addConstraint:", "v@:@"),
            ("addConstraints:", "v@:@"),
            ("removeConstraint:", "v@:@"),
            ("removeConstraints:", "v@:@"),
            ("constraints", "@@:"),
            ("constraintsAffectingLayoutForAxis:", "@@:q"),
            ("setTranslatesAutoresizingMaskIntoConstraints:", "v@:B"),
            ("translatesAutoresizingMaskIntoConstraints", "B@:"),
            ("hasAmbiguousLayout", "B@:"),
            ("exerciseAmbiguityInLayout", "v@:"),
            ("alignmentRectForFrame:", "{CGRect}@:{CGRect}"),
            ("frameForAlignmentRect:", "{CGRect}@:{CGRect}"),
            ("alignmentRectInsets", "{UIEdgeInsets}@:"),
            ("viewForFirstBaselineLayout", "@@:"),
            ("viewForLastBaselineLayout", "@@:"),
            ("viewForBaselineLayout", "@@:"),
            ("leftAnchor", "@@:"),
            ("rightAnchor", "@@:"),
            ("topAnchor", "@@:"),
            ("bottomAnchor", "@@:"),
            ("leadingAnchor", "@@:"),
            ("trailingAnchor", "@@:"),
            ("widthAnchor", "@@:"),
            ("heightAnchor", "@@:"),
            ("centerXAnchor", "@@:"),
            ("centerYAnchor", "@@:"),
            ("firstBaselineAnchor", "@@:"),
            ("lastBaselineAnchor", "@@:"),
            ("convertPoint:toView:", "{CGPoint}@:{CGPoint}@"),
            ("convertPoint:fromView:", "{CGPoint}@:{CGPoint}@"),
            ("convertRect:toView:", "{CGRect}@:{CGRect}@"),
            ("convertRect:fromView:", "{CGRect}@:{CGRect}@"),
            ("hitTest:withEvent:", "@@:{CGPoint}@"),
            ("pointInside:withEvent:", "B@:{CGPoint}@"),
            ("addGestureRecognizer:", "v@:@"),
            ("removeGestureRecognizer:", "v@:@"),
            ("gestureRecognizers", "@@:"),
            ("setGestureRecognizers:", "v@:@"),
            ("addInteraction:", "v@:@"),
            ("removeInteraction:", "v@:@"),
            ("interactions", "@@:"),
            ("setInteractions:", "v@:@"),
            ("animateWithDuration:animations:", "v@:d@"),
            ("animateWithDuration:animations:completion:", "v@:d@@"),
            ("animateWithDuration:delay:options:animations:completion:", "v@:ddQ@@"),
            ("animateWithDuration:delay:usingSpringWithDamping:initialSpringVelocity:options:animations:completion:", "v@:ddddQ@@"),
            ("animateKeyframesWithDuration:delay:options:animations:completion:", "v@:ddQ@@"),
            ("addKeyframeWithRelativeStartTime:relativeDuration:animations:", "v@:dd@"),
            ("transitionWithView:duration:options:animations:completion:", "v@:@dQ@@"),
            ("transitionFromView:toView:duration:options:completion:", "v@:@@dQ@"),
            ("beginAnimations:context:", "v@:@^v"),
            ("commitAnimations", "v@:"),
            ("setAnimationDuration:", "v@:d"),
            ("setAnimationDelay:", "v@:d"),
            ("setAnimationCurve:", "v@:q"),
            ("setAnimationRepeatCount:", "v@:f"),
            ("setAnimationRepeatAutoreverses:", "v@:B"),
            ("setAnimationBeginsFromCurrentState:", "v@:B"),
            ("setAnimationDelegate:", "v@:@"),
            ("setAnimationWillStartSelector:", "v@::"),
            ("setAnimationDidStopSelector:", "v@::"),
            ("setAnimationsEnabled:", "v@:B"),
            ("areAnimationsEnabled", "B@:"),
            ("performWithoutAnimation:", "v@:@"),
            ("animateWithSpringDuration:bounce:initialSpringVelocity:delay:options:animations:completion:", "v@:dddddQ@@"),
            ("animateSpringDuration:bounce:initialSpringVelocity:delay:options:animations:completion:", "v@:dddddQ@@"),
            ("traitCollection", "@@:"),
            ("traitCollectionDidChange:", "v@:@"),
            ("overrideUserInterfaceStyle", "q@:"),
            ("setOverrideUserInterfaceStyle:", "v@:q"),
            ("tintColorDidChange", "v@:"),
            ("layoutMarginsDidChange", "v@:"),
            ("safeAreaInsetsDidChange", "v@:"),
            ("endEditing:", "B@:B"),
            ("setRestorationIdentifier:", "v@:@"),
            ("restorationIdentifier", "@@:"),
            ("encodeRestorableStateWithCoder:", "v@:@"),
            ("decodeRestorableStateWithCoder:", "v@:@"),
            ("encodeWithCoder:", "v@:@"),
            ("appearance", "@@:"),
            ("appearanceWhenContainedInInstancesOfClasses:", "@@:@"),
            ("appearanceForTraitCollection:", "@@:@"),
            ("appearanceForTraitCollection:whenContainedInInstancesOfClasses:", "@@:@@"),
            ("layerClass", "#@:"),
            ("addMotionEffect:", "v@:@"),
            ("removeMotionEffect:", "v@:@"),
            ("motionEffects", "@@:"),
            ("setMotionEffects:", "v@:@"),
            ("setFocusGroupIdentifier:", "v@:@"),
            ("focusGroupIdentifier", "@@:"),
            ("canBecomeFocused", "B@:"),
            ("isFocused", "B@:"),
            ("setFocusEffect:", "v@:@"),
            ("focusEffect", "@@:"),
            ("preferredFocusEnvironments", "@@:"),
            ("shouldUpdateFocusInContext:", "B@:@"),
            ("didUpdateFocusInContext:withAnimationCoordinator:", "v@:@@"),
            ("setNeedsFocusUpdate", "v@:"),
            ("updateFocusIfNeeded", "v@:"),
            ("focusGroupPriority", "q@:"),
            ("setFocusGroupPriority:", "v@:q"),
            ("focusItemContainer", "@@:"),
            ("parentFocusEnvironment", "@@:"),
            ("focusItemsInRect:", "@@:{CGRect}"),
            ("setCornerConfiguration:", "v@:@"),
            ("cornerConfiguration", "@@:"),
            ("setBackgroundColor:", "v@:@"),
            ("effectiveRadiusCorner:", "d@:q"),
            ("barOnEdge:extent:", "@@:q{CGRect}"),
            ("directionalEdgeInsetsForLayoutRegion:", "{NSDirectionalEdgeInsets}@:@"),
            ("edgeInsetsForLayoutRegion:", "{UIEdgeInsets}@:@"),
            ("appliedContentSizeCategoryLimitsDescription", "@@:"),
            ("appEntityUIElementProvider", "@@:"),
            ("division", "d@:"),
            ("forBaselineLayout", "@@:"),
            ("forFirstBaselineLayout", "@@:"),
            ("forLastBaselineLayout", "@@:"),
        ],
        "UIViewController" => vec![
            ("initWithNibName:bundle:", "@@:@@"),
            ("initWithCoder:", "@@:@"),
            ("loadView", "v@:"),
            ("viewWillDisappear:", "v@:B"),
            ("viewDidDisappear:", "v@:B"),
            ("viewWillLayoutSubviews", "v@:"),
            ("viewDidLayoutSubviews", "v@:"),
            ("viewWillTransitionToSize:withTransitionCoordinator:", "v@:{CGSize}@"),
            ("traitCollectionDidChange:", "v@:@"),
            ("willTransitionToTraitCollection:withTransitionCoordinator:", "v@:@@"),
            ("viewIfLoaded", "@@:"),
            ("isViewLoaded", "B@:"),
            ("loadViewIfNeeded", "v@:"),
            ("viewRespectsSystemMinimumLayoutMargins", "B@:"),
            ("setViewRespectsSystemMinimumLayoutMargins:", "v@:B"),
            ("title", "@@:"),
            ("setTitle:", "v@:@"),
            ("navigationItem", "@@:"),
            ("tabBarItem", "@@:"),
            ("setTabBarItem:", "v@:@"),
            ("navigationController", "@@:"),
            ("tabBarController", "@@:"),
            ("splitViewController", "@@:"),
            ("parentViewController", "@@:"),
            ("childViewControllers", "@@:"),
            ("addChildViewController:", "v@:@"),
            ("removeFromParentViewController", "v@:"),
            ("willMoveToParentViewController:", "v@:@"),
            ("didMoveToParentViewController:", "v@:@"),
            ("presentingViewController", "@@:"),
            ("presentedViewController", "@@:"),
            ("presentViewController:animated:completion:", "v@:@B@"),
            ("dismissViewControllerAnimated:completion:", "v@:B@"),
            ("modalPresentationStyle", "q@:"),
            ("setModalPresentationStyle:", "v@:q"),
            ("modalTransitionStyle", "q@:"),
            ("setModalTransitionStyle:", "v@:q"),
            ("definesPresentationContext", "B@:"),
            ("setDefinesPresentationContext:", "v@:B"),
            ("providesPresentationContextTransitionStyle", "B@:"),
            ("setProvidesPresentationContextTransitionStyle:", "v@:B"),
            ("modalInPopover", "B@:"),
            ("setModalInPopover:", "v@:B"),
            ("isModalInPresentation", "B@:"),
            ("setIsModalInPresentation:", "v@:B"),
            ("popoverPresentationController", "@@:"),
            ("transitionCoordinator", "@@:"),
            ("isBeingPresented", "B@:"),
            ("isBeingDismissed", "B@:"),
            ("isMovingToParentViewController", "B@:"),
            ("isMovingFromParentViewController", "B@:"),
            ("beginAppearanceTransition:animated:", "v@:BB"),
            ("endAppearanceTransition", "v@:"),
            ("shouldAutomaticallyForwardAppearanceMethods", "B@:"),
            ("showViewController:sender:", "v@:@@"),
            ("showDetailViewController:sender:", "v@:@@"),
            ("targetViewControllerForAction:sender:", "@@::@"),
            ("setEditing:animated:", "v@:BB"),
            ("isEditing", "B@:"),
            ("setEditing:", "v@:B"),
            ("editButtonItem", "@@:"),
            ("toolbarItems", "@@:"),
            ("setToolbarItems:", "v@:@"),
            ("setToolbarItems:animated:", "v@:@B"),
            ("hidesBottomBarWhenPushed", "B@:"),
            ("setHidesBottomBarWhenPushed:", "v@:B"),
            ("extendedLayoutIncludesOpaqueBars", "B@:"),
            ("setExtendedLayoutIncludesOpaqueBars:", "v@:B"),
            ("edgesForExtendedLayout", "Q@:"),
            ("setEdgesForExtendedLayout:", "v@:Q"),
            ("automaticallyAdjustsScrollViewInsets", "B@:"),
            ("setAutomaticallyAdjustsScrollViewInsets:", "v@:B"),
            ("additionalSafeAreaInsets", "{UIEdgeInsets}@:"),
            ("setAdditionalSafeAreaInsets:", "v@:{UIEdgeInsets}"),
            ("overrideUserInterfaceStyle", "q@:"),
            ("setOverrideUserInterfaceStyle:", "v@:q"),
            ("preferredStatusBarStyle", "q@:"),
            ("prefersStatusBarHidden", "B@:"),
            ("preferredStatusBarUpdateAnimation", "q@:"),
            ("setNeedsStatusBarAppearanceUpdate", "v@:"),
            ("childViewControllerForStatusBarStyle", "@@:"),
            ("childViewControllerForStatusBarHidden", "@@:"),
            ("supportedInterfaceOrientations", "Q@:"),
            ("preferredInterfaceOrientationForPresentation", "q@:"),
            ("shouldAutorotate", "B@:"),
            ("prefersHomeIndicatorAutoHidden", "B@:"),
            ("setNeedsUpdateOfHomeIndicatorAutoHidden", "v@:"),
            ("preferredScreenEdgesDeferringSystemGestures", "Q@:"),
            ("setNeedsUpdateOfScreenEdgesDeferringSystemGestures", "v@:"),
            ("childViewControllerForScreenEdgesDeferringSystemGestures", "@@:"),
            ("childViewControllerForHomeIndicatorAutoHidden", "@@:"),
            ("preferredContentSize", "{CGSize}@:"),
            ("setPreferredContentSize:", "v@:{CGSize}"),
            ("nibName", "@@:"),
            ("nibBundle", "@@:"),
            ("storyboard", "@@:"),
            ("restorationIdentifier", "@@:"),
            ("setRestorationIdentifier:", "v@:@"),
            ("restorationClass", "#@:"),
            ("setRestorationClass:", "v@:#"),
            ("encodeRestorableStateWithCoder:", "v@:@"),
            ("decodeRestorableStateWithCoder:", "v@:@"),
            ("userActivity", "@@:"),
            ("setUserActivity:", "v@:@"),
            ("updateUserActivityState:", "v@:@"),
            ("restoreUserActivityState:", "v@:@"),
            ("applicationFinishedRestoringState", "v@:"),
            ("contentUnavailableConfiguration", "@@:"),
            ("setContentUnavailableConfiguration:", "v@:@"),
            ("traitCollection", "@@:"),
            ("systemMinimumLayoutMargins", "{UIEdgeInsets}@:"),
            ("setNeedsUpdateOfSupportedInterfaceOrientations", "v@:"),
            ("viewLayoutMarginsDidChange", "v@:"),
            ("viewSafeAreaInsetsDidChange", "v@:"),
            ("preferredFocusEnvironments", "@@:"),
            ("setNeedsFocusUpdate", "v@:"),
            ("updateFocusIfNeeded", "v@:"),
            ("shouldUpdateFocusInContext:", "B@:@"),
            ("didUpdateFocusInContext:withAnimationCoordinator:", "v@:@@"),
            ("prepareForSegue:sender:", "v@:@@"),
            ("shouldPerformSegueWithIdentifier:sender:", "B@:@@"),
            ("performSegueWithIdentifier:sender:", "v@:@@"),
            ("unwindForSegue:towardsViewController:", "v@:@@"),
            ("canPerformUnwindSegueAction:fromViewController:withSender:", "B@::@@"),
            ("allowedChildViewControllersForUnwindingFromSource:", "@@:@"),
            ("childViewControllerContainingSegueSource:", "@@:@"),
            ("segueForUnwindingToViewController:fromViewController:identifier:", "@@:@@@"),
            ("transitionFromViewController:toViewController:duration:options:animations:completion:", "v@:@@dQ@@"),
            ("attemptRotationToDeviceOrientation", "v@:"),
            ("prefersPointerLocked", "B@:"),
            ("setNeedsUpdateOfPrefersPointerLocked", "v@:"),
            ("childViewControllerForPointerLock", "@@:"),
            ("requiresPointerLockForCurrentDevice", "B@:"),
            ("setNeedsUpdateOfRequiresPointerLock", "v@:"),
            ("wantsFullScreenLayout", "B@:"),
            ("setWantsFullScreenLayout:", "v@:B"),
            ("modalTransitionCapturesStatusBarAppearance", "B@:"),
            ("setModalTransitionCapturesStatusBarAppearance:", "v@:B"),
            ("searchController", "@@:"),
            ("setSearchController:", "v@:@"),
            ("focusGroupIdentifier", "@@:"),
            ("setFocusGroupIdentifier:", "v@:@"),
            ("parentFocusEnvironment", "@@:"),
            ("focusItemContainer", "@@:"),
            ("focusItemsInRect:", "@@:{CGRect}"),
            ("setNeedsUpdateOfTraitCollection", "v@:"),
            ("updateTraitCollection", "v@:"),
            ("registerForTraitChanges:handler:", "@@:@"),
            ("registerForTraitChanges:withTarget:action:", "@@:@:@"),
            ("registerForTraitChanges:withHandler:", "@@:@"),
            ("unregisterForTraitChanges:", "v@:@"),
        ],
        "UIWindow" => vec![
            ("initWithWindowScene:", "@@:@"),
            ("windowScene", "@@:"),
            ("setWindowScene:", "v@:@"),
            ("makeKeyWindow", "v@:"),
            ("resignKeyWindow", "v@:"),
            ("isKeyWindow", "B@:"),
            ("windowLevel", "d@:"),
            ("setWindowLevel:", "v@:d"),
            ("screen", "@@:"),
            ("setScreen:", "v@:@"),
            ("coordinateSpace", "@@:"),
            ("sendEvent:", "v@:@"),
            ("convertPoint:toWindow:", "{CGPoint}@:{CGPoint}@"),
            ("convertPoint:fromWindow:", "{CGPoint}@:{CGPoint}@"),
            ("convertRect:toWindow:", "{CGRect}@:{CGRect}@"),
            ("convertRect:fromWindow:", "{CGRect}@:{CGRect}@"),
            ("beginRotation", "v@:"),
            ("endRotation", "v@:"),
        ],
        _ => vec![],
    }
}
impl UIKitRuntime {
    /// Extended state for a view, created on first use.
    pub fn view_ext_mut(&mut self, view: ViewId) -> &mut ViewExt {
        self.wave2.view_ext.entry(view).or_default()
    }

    pub fn view_ext(&self, view: ViewId) -> ViewExt {
        self.wave2.view_ext.get(&view).cloned().unwrap_or_default()
    }

    /// Extended state for a controller, created on first use.
    pub fn controller_ext_mut(&mut self, controller: ControllerId) -> &mut ControllerExt {
        self.wave2.controller_ext.entry(controller).or_default()
    }

    pub fn controller_ext(&self, controller: ControllerId) -> ControllerExt {
        self.wave2
            .controller_ext
            .get(&controller)
            .cloned()
            .unwrap_or_default()
    }

    /// Allocate an aux handle tagged with its class.
    pub fn alloc_aux(&mut self, class: &str) -> u64 {
        let handle = self.next_aux;
        self.next_aux += 1;
        self.wave2.aux_class.insert(handle, class.to_string());
        handle
    }

    /// The window view at the root of a view's hierarchy, if
    /// the view is in a window.
    pub fn window_of(&self, view: ViewId) -> Option<ViewId> {
        let mut current = view;
        for _ in 0..256 {
            let v = self.views.get(&current)?;
            if self.windows.contains_key(&WindowId(current.0)) {
                return Some(current);
            }
            current = v.superview?;
        }
        None
    }

    /// The controller owning a view (the controller whose
    /// view is this view or an ancestor), if any.
    pub fn controller_of_view(&self, view: ViewId) -> Option<ControllerId> {
        let mut current = Some(view);
        for _ in 0..256 {
            let id = current?;
            for (controller, state) in &self.controllers {
                if state.view == Some(id) {
                    return Some(*controller);
                }
            }
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        None
    }

    /// A view's frame in window coordinates (identity when
    /// the view is not in a window: accumulated to the root).
    pub fn frame_in_window(&self, view: ViewId, frames: &HashMap<ViewId, CGRect>) -> CGRect {
        let mut frame = frames
            .get(&view)
            .copied()
            .unwrap_or_else(|| self.views.get(&view).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)));
        let mut current = view;
        for _ in 0..256 {
            let Some(parent) = self.views.get(&current).and_then(|v| v.superview) else {
                break;
            };
            let parent_frame = frames
                .get(&parent)
                .copied()
                .unwrap_or_else(|| self.views.get(&parent).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)));
            let mut ox = parent_frame.x();
            let mut oy = parent_frame.y();
            if let Some(scroll) = self.scroll_views.get(&parent) {
                ox -= scroll.content_offset.x;
                oy -= scroll.content_offset.y;
            }
            frame = CGRect::new(frame.x() + ox, frame.y() + oy, frame.width(), frame.height());
            current = parent;
        }
        frame
    }

    /// Safe-area insets for a view: the window's safe rect
    /// (47 top, 34 bottom) intersected with the view.
    pub fn safe_area_insets(&self, view: ViewId) -> (f32, f32, f32, f32) {
        let frames = HashMap::new();
        let frame = self.frame_in_window(view, &frames);
        let Some(window) = self.window_of(view) else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        let window_frame = self
            .views
            .get(&window)
            .map(|v| v.frame)
            .unwrap_or(main_screen_bounds());
        let mut insets = (
            (47.0 - frame.y()).max(0.0),
            (0.0 - frame.x()).max(0.0),
            (frame.max_y() - (window_frame.height() - 34.0)).max(0.0),
            (frame.max_x() - window_frame.width()).max(0.0),
        );
        if let Some(controller) = self.controller_of_view(view) {
            let extra = self.controller_ext(controller).additional_safe_area_insets;
            insets.0 += extra.0;
            insets.1 += extra.1;
            insets.2 += extra.2;
            insets.3 += extra.3;
        }
        insets
    }

    /// The effective trait collection for a view: the runtime
    /// traits with the nearest overrideUserInterfaceStyle in
    /// the ancestor chain applied.
    pub fn effective_traits(&self, view: ViewId) -> TraitState {
        let mut traits = TraitState {
            style: match self.trait_collection.user_interface_style {
                UserInterfaceStyle::Dark => 2,
                UserInterfaceStyle::Light => 1,
                UserInterfaceStyle::Unspecified => 1,
            },
            horizontal_size: match self.trait_collection.horizontal_size_class {
                SizeClass::Compact => 1,
                SizeClass::Regular => 2,
                SizeClass::Unspecified => 0,
            },
            vertical_size: match self.trait_collection.vertical_size_class {
                SizeClass::Compact => 1,
                SizeClass::Regular => 2,
                SizeClass::Unspecified => 0,
            },
            content_size_category: self.trait_collection.preferred_content_size_category.clone(),
            ..TraitState::default()
        };
        if traits.content_size_category.is_empty() {
            traits.content_size_category = "UICTContentSizeCategoryL".to_string();
        }
        let mut current = Some(view);
        for _ in 0..256 {
            let Some(id) = current else { break };
            let ext = self.view_ext(id);
            if ext.override_style != 0 {
                traits.style = ext.override_style;
                break;
            }
            if let Some(controller) = self.controller_of_view(id) {
                let cext = self.controller_ext(controller);
                if cext.override_style != 0 {
                    traits.style = cext.override_style;
                    break;
                }
            }
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        traits
    }

    /// Resolve a color handle against a trait style.
    pub fn resolve_color(&self, handle: u64, style: i64) -> Option<CGColor> {
        let base = self.colors.get(&handle).copied()?;
        if style == 2 {
            if let Some(ext) = self.wave2.color_ext.get(&handle) {
                if let Some(dark) = ext.dark {
                    return Some(dark);
                }
            }
        }
        Some(base)
    }

    /// A view's effective tint color: its own, else the
    /// nearest ancestor's, else the system blue.
    pub fn effective_tint(&self, view: ViewId) -> CGColor {
        let mut current = Some(view);
        for _ in 0..256 {
            let Some(id) = current else { break };
            if let Some(tint) = self.view_ext(id).tint_color {
                return tint;
            }
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        CGColor::rgb(0.0, 122.0 / 255.0, 1.0)
    }

    /// Baseline offset from a view's top edge: the first
    /// baseline for text views, the bottom edge otherwise.
    pub fn baseline_offset(&self, view: ViewId, height: f32, last: bool) -> f32 {
        if let Some(label) = self.labels.get(&view) {
            let ext = self.wave2.label_ext.get(&view).cloned().unwrap_or_default();
            let layout = text::layout_label_text(self, label, &ext, height.max(1.0));
            if last {
                return layout.first_baseline + (layout.lines.len().saturating_sub(1) as f32) * layout.line_height;
            }
            return layout.first_baseline;
        }
        if self.buttons.contains_key(&view) {
            let font = self.button_font(view);
            return (height - font.line_height()) / 2.0 + font.ascent();
        }
        if let Some(field) = self.wave2.text_field_ext.get(&view) {
            return (height - field.font.line_height()) / 2.0 + field.font.ascent();
        }
        height
    }

    /// The font a button's title draws with (its title
    /// label's font).
    pub fn button_font(&self, view: ViewId) -> CGFont {
        if let Some(ext) = self.wave2.button_ext.get(&view) {
            if let Some(label) = ext.title_label {
                if let Some(state) = self.labels.get(&label) {
                    return state.font.clone();
                }
            }
        }
        CGFont::test_font(17.0)
    }

    /// The intrinsic content size of a view; -1 in a
    /// dimension means no intrinsic size there.
    pub fn intrinsic_size(&self, view: ViewId) -> CGSize {
        let no_metric = -1.0f32;
        let Some(state) = self.views.get(&view) else {
            return CGSize::new(no_metric, no_metric);
        };
        if let Some(label) = self.labels.get(&view) {
            let ext = self.wave2.label_ext.get(&view).cloned().unwrap_or_default();
            let width = if ext.preferred_max_layout_width > 0.0 {
                ext.preferred_max_layout_width
            } else if state.frame.width() > 0.0 && label.number_of_lines != 1 {
                state.frame.width()
            } else {
                f32::INFINITY
            };
            let layout = text::layout_label_text(self, label, &ext, width);
            return CGSize::new(layout.width, layout.height);
        }
        if self.buttons.contains_key(&view) {
            return controls::button_intrinsic_size(self, view);
        }
        if let Some(ext) = self.wave2.image_view_ext.get(&view) {
            if ext.image != 0 {
                if let Some(image) = self.wave2.images.get(&ext.image) {
                    return image_point_size(image);
                }
            }
            return CGSize::new(no_metric, no_metric);
        }
        if self.stacks.contains_key(&view) {
            return self.stack_intrinsic_size(view);
        }
        if self.switches.contains_key(&view) {
            return CGSize::new(51.0, 31.0);
        }
        if self.steppers.contains_key(&view) {
            return CGSize::new(94.0, 29.0);
        }
        if self.sliders.contains_key(&view) {
            return CGSize::new(no_metric, 31.0);
        }
        if let Some(segmented) = self.segmented_controls.get(&view) {
            let ext = self.wave2.segmented_ext.get(&view).cloned().unwrap_or_default();
            let mut width = 0.0f32;
            for (index, title) in segmented.segments.iter().enumerate() {
                if let Some(w) = ext.widths.get(index) {
                    if *w > 0.0 {
                        width += w;
                        continue;
                    }
                }
                let font = CGFont::test_font(13.0);
                width += font.measure_text(title) + 24.0;
            }
            return CGSize::new(width.max(0.0), 32.0);
        }
        if let Some(page) = self.page_controls.get(&view) {
            return CGSize::new(page.number_of_pages as f32 * 16.0, 20.0);
        }
        if let Some(indicator) = self.activity_indicators.get(&view) {
            return match indicator.style {
                ActivityIndicatorStyle::Large => CGSize::new(37.0, 37.0),
                ActivityIndicatorStyle::Medium => CGSize::new(20.0, 20.0),
            };
        }
        if self.progress_views.contains_key(&view) {
            return CGSize::new(no_metric, 2.0);
        }
        if self.text_fields.contains_key(&view) {
            let ext = self.wave2.text_field_ext.get(&view).cloned().unwrap_or_default();
            let height = match ext.border_style {
                3 => 34.0,
                _ => ext.font.line_height() + 12.0,
            };
            return CGSize::new(no_metric, height);
        }
        if self.text_views.contains_key(&view) {
            let ext = self.wave2.text_view_ext.get(&view).cloned().unwrap_or_default();
            let text = self.text_views[&view].text.clone();
            let width = if state.frame.width() > 0.0 {
                state.frame.width()
            } else {
                200.0
            };
            let inner = (width - ext.text_container_inset.1 - ext.text_container_inset.3).max(1.0);
            let lines = text::wrap_text(&text, &ext.font, inner);
            let height = lines.len() as f32 * ext.font.line_height()
                + ext.text_container_inset.0
                + ext.text_container_inset.2;
            return CGSize::new(no_metric, height);
        }
        if self.search_bars.contains_key(&view) {
            let ext = self.wave2.search_bar_ext.get(&view).cloned().unwrap_or_default();
            return CGSize::new(no_metric, if ext.shows_scope_bar { 88.0 } else { 56.0 });
        }
        if self.pickers.contains_key(&view) {
            return CGSize::new(no_metric, 216.0);
        }
        if self.date_pickers.contains_key(&view) {
            let ext = self.wave2.date_ext.get(&view).cloned().unwrap_or_default();
            return match ext.preferred_style {
                2 => CGSize::new(320.0, 400.0),
                _ => CGSize::new(no_metric, 216.0),
            };
        }
        if self.wave2.refresh_ext.contains_key(&view) {
            return CGSize::new(no_metric, 60.0);
        }
        CGSize::new(no_metric, no_metric)
    }

    /// A stack view's fitting size from its arranged
    /// subviews' intrinsic sizes.
    pub fn stack_intrinsic_size(&self, view: ViewId) -> CGSize {
        let Some(stack) = self.stacks.get(&view) else {
            return CGSize::new(-1.0, -1.0);
        };
        let ext = self.wave2.stack_ext.get(&view).cloned().unwrap_or_default();
        let margins = if ext.margins_relative {
            self.view_ext(view).layout_margins
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let visible: Vec<ViewId> = stack
            .arranged_subviews
            .iter()
            .copied()
            .filter(|child| !self.views.get(child).map(|v| v.hidden).unwrap_or(false))
            .collect();
        let mut along = 0.0f32;
        let mut across = 0.0f32;
        for (index, child) in visible.iter().enumerate() {
            let intrinsic = self.intrinsic_size(*child);
            let current = self.views.get(child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
            let (child_along, child_across) = match stack.axis {
                StackAxis::Vertical => (
                    if intrinsic.height > 0.0 { intrinsic.height } else { current.height() },
                    if intrinsic.width > 0.0 { intrinsic.width } else { current.width() },
                ),
                StackAxis::Horizontal => (
                    if intrinsic.width > 0.0 { intrinsic.width } else { current.width() },
                    if intrinsic.height > 0.0 { intrinsic.height } else { current.height() },
                ),
            };
            along += child_along;
            if index + 1 < visible.len() {
                along += ext.custom_spacing.get(child).copied().unwrap_or(stack.spacing);
            }
            across = across.max(child_across);
        }
        match stack.axis {
            StackAxis::Vertical => CGSize::new(
                across + margins.1 + margins.3,
                along + margins.0 + margins.2,
            ),
            StackAxis::Horizontal => CGSize::new(
                along + margins.1 + margins.3,
                across + margins.0 + margins.2,
            ),
        }
    }

    /// Lay out a stack's arranged subviews inside its frame.
    /// Returns frames in stack coordinates.
    pub fn stack_layout_frames(&self, view: ViewId, frame: CGRect) -> Vec<(ViewId, CGRect)> {
        let Some(stack) = self.stacks.get(&view) else {
            return Vec::new();
        };
        let ext = self.wave2.stack_ext.get(&view).cloned().unwrap_or_default();
        let margins = if ext.margins_relative {
            self.view_ext(view).layout_margins
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let visible: Vec<ViewId> = stack
            .arranged_subviews
            .iter()
            .copied()
            .filter(|child| !self.views.get(child).map(|v| v.hidden).unwrap_or(false))
            .collect();
        if visible.is_empty() {
            return Vec::new();
        }
        let vertical = matches!(stack.axis, StackAxis::Vertical);
        let available_along = if vertical {
            (frame.height() - margins.0 - margins.2).max(0.0)
        } else {
            (frame.width() - margins.1 - margins.3).max(0.0)
        };
        let available_across = if vertical {
            (frame.width() - margins.1 - margins.3).max(0.0)
        } else {
            (frame.height() - margins.0 - margins.2).max(0.0)
        };
        let spacing_total: f32 = visible
            .iter()
            .take(visible.len() - 1)
            .map(|child| ext.custom_spacing.get(child).copied().unwrap_or(stack.spacing))
            .sum();
        let mut sizes: Vec<(f32, f32, bool)> = visible
            .iter()
            .map(|child| {
                let intrinsic = self.intrinsic_size(*child);
                let current = self.views.get(child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
                let along = if vertical {
                    if intrinsic.height > 0.0 { intrinsic.height } else { current.height() }
                } else if intrinsic.width > 0.0 {
                    intrinsic.width
                } else {
                    current.width()
                };
                let across = if vertical {
                    if intrinsic.width > 0.0 { intrinsic.width } else { current.width() }
                } else if intrinsic.height > 0.0 {
                    intrinsic.height
                } else {
                    current.height()
                };
                let across_has_metric = if vertical {
                    intrinsic.width > 0.0
                } else {
                    intrinsic.height > 0.0
                };
                (along.max(0.0), across.max(0.0), across_has_metric)
            })
            .collect();
        let intrinsic_total: f32 = sizes.iter().map(|s| s.0).sum();
        let content_space = (available_along - spacing_total).max(0.0);
        match ext.distribution {
            1 => {
                // fillEqually
                let each = content_space / visible.len() as f32;
                for size in &mut sizes {
                    size.0 = each;
                }
            }
            2 => {
                // fillProportionally
                if intrinsic_total > 0.0 {
                    for size in &mut sizes {
                        size.0 = content_space * size.0 / intrinsic_total;
                    }
                }
            }
            3 | 4 => {
                // equalSpacing / equalCentering: intrinsic
                // sizes, spacing or centers absorb the slack.
                if intrinsic_total > content_space && intrinsic_total > 0.0 {
                    for size in &mut sizes {
                        size.0 *= content_space / intrinsic_total;
                    }
                }
            }
            _ => {
                // fill: stretch the lowest-hugging child, shrink
                // the lowest-compression-resistance children.
                let extra = content_space - intrinsic_total;
                if extra > 0.0 {
                    let mut stretch = 0usize;
                    let mut lowest = f32::INFINITY;
                    for (index, child) in visible.iter().enumerate() {
                        let ext_child = self.view_ext(*child);
                        let hugging = if vertical { ext_child.hugging_v } else { ext_child.hugging_h };
                        if hugging < lowest {
                            lowest = hugging;
                            stretch = index;
                        }
                    }
                    sizes[stretch].0 += extra;
                } else if extra < 0.0 {
                    let mut deficit = -extra;
                    let mut order: Vec<usize> = (0..visible.len()).collect();
                    order.sort_by(|a, b| {
                        let ea = self.view_ext(visible[*a]);
                        let eb = self.view_ext(visible[*b]);
                        let ra = if vertical { ea.compression_v } else { ea.compression_h };
                        let rb = if vertical { eb.compression_v } else { eb.compression_h };
                        ra.partial_cmp(&rb).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    for index in order {
                        if deficit <= 0.0 {
                            break;
                        }
                        let shrink = sizes[index].0.min(deficit);
                        sizes[index].0 -= shrink;
                        deficit -= shrink;
                    }
                }
            }
        }
        // Cross-axis sizes by alignment.
        let baseline_max = if !vertical && (ext.alignment == 4 || ext.alignment == 5) {
            visible
                .iter()
                .zip(sizes.iter())
                .map(|(child, size)| self.baseline_offset(*child, size.1, ext.alignment == 5))
                .fold(0.0f32, f32::max)
        } else {
            0.0
        };
        let mut out = Vec::new();
        let gap = if ext.distribution == 3 && visible.len() > 1 {
            let used: f32 = sizes.iter().map(|s| s.0).sum();
            ((available_along - used) / (visible.len() - 1) as f32).max(0.0)
        } else {
            0.0
        };
        let mut cursor = if vertical { margins.0 } else { margins.1 };
        for (index, child) in visible.iter().enumerate() {
            let (along, mut across, across_has_metric) = sizes[index];
            if ext.alignment == 0 && across_has_metric {
                across = available_across;
            }
            // A stack never assigns a zero-size frame: fall
            // back to the child's current dimension, which
            // create_view guarantees positive.
            let current = self.views.get(child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 1.0, 1.0));
            let along = if along > 0.0 {
                along
            } else if vertical {
                current.height()
            } else {
                current.width()
            };
            let across = if across > 0.0 {
                across
            } else if vertical {
                current.width()
            } else {
                current.height()
            };
            let across_pos = match ext.alignment {
                2 => {
                    let start = if vertical { margins.1 } else { margins.0 };
                    start + (available_across - across) / 2.0
                }
                3 => {
                    let end = if vertical {
                        frame.width() - margins.3
                    } else {
                        frame.height() - margins.2
                    };
                    end - across
                }
                4 | 5 if !vertical => {
                    margins.0 + baseline_max - self.baseline_offset(*child, across, ext.alignment == 5)
                }
                _ => {
                    if vertical {
                        margins.1
                    } else {
                        margins.0
                    }
                }
            };
            let along_pos = if ext.distribution == 4 {
                let center = available_along * (index as f32 + 0.5) / visible.len() as f32;
                let start = if vertical { margins.0 } else { margins.1 };
                (start + center - along / 2.0).max(start)
            } else {
                cursor
            };
            let child_frame = if vertical {
                CGRect::new(across_pos, along_pos, across, along)
            } else {
                CGRect::new(along_pos, across_pos, along, across)
            };
            out.push((*child, child_frame));
            if ext.distribution == 3 {
                cursor += along + gap;
            } else if ext.distribution != 4 {
                cursor += along
                    + ext
                        .custom_spacing
                        .get(child)
                        .copied()
                        .unwrap_or(stack.spacing);
            }
        }
        out
    }

    /// Solve the constraints registered on `superview` for
    /// its children, writing into `frames`.
    fn solve_constraints(
        &self,
        superview: ViewId,
        superview_frame: CGRect,
        frames: &mut HashMap<ViewId, CGRect>,
    ) {
        let constraint_ids = self.view_ext(superview).constraints;
        let mut constraints: Vec<ConstraintState> = constraint_ids
            .iter()
            .filter_map(|id| self.wave2.constraints.get(id).cloned())
            .filter(|c| c.active)
            .collect();
        if constraints.is_empty() {
            return;
        }
        constraints.sort_by(|a, b| {
            b.priority
                .partial_cmp(&a.priority)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Seed frames for constraint participants.
        let mut participants: Vec<ViewId> = Vec::new();
        for constraint in &constraints {
            for owner in [Some(constraint.first.owner), constraint.second.map(|s| s.owner)]
                .into_iter()
                .flatten()
            {
                if let AnchorOwner::View(view) = owner {
                    if view != superview && !participants.contains(&view) {
                        participants.push(view);
                    }
                }
            }
        }
        for view in &participants {
            frames.entry(*view).or_insert_with(|| {
                self.views.get(view).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
            });
        }
        // Locked components per view: (x, y, w, h) with the
        // priority that locked them. Intrinsic sizes seed w/h
        // at priority 0 so any constraint overrides them.
        let mut locked: HashMap<ViewId, [f32; 4]> = HashMap::new();
        for view in &participants {
            let intrinsic = self.intrinsic_size(*view);
            let frame = frames[view];
            let mut f = frame;
            let mut locks = [-1.0f32; 4];
            if intrinsic.width >= 0.0 {
                f = CGRect::new(f.x(), f.y(), intrinsic.width, f.height());
                locks[2] = 0.0;
            }
            if intrinsic.height >= 0.0 {
                f = CGRect::new(f.x(), f.y(), f.width(), intrinsic.height);
                locks[3] = 0.0;
            }
            frames.insert(*view, f);
            locked.insert(*view, locks);
        }
        let rtl = self.wave2.app.layout_direction == 1;
        for _pass in 0..60 {
            let mut changed = false;
            for constraint in &constraints {
                let Some(rhs) = self.constraint_rhs(constraint, superview, superview_frame, frames)
                else {
                    continue;
                };
                let AnchorOwner::View(target) = constraint.first.owner else {
                    continue;
                };
                if target == superview {
                    continue;
                }
                let current = self.attr_value(
                    constraint.first,
                    superview,
                    superview_frame,
                    frames,
                );
                let satisfied = match current {
                    Some(value) => match constraint.relation {
                        -1 => value <= rhs + 0.01,
                        1 => value >= rhs - 0.01,
                        _ => (value - rhs).abs() <= 0.01,
                    },
                    None => false,
                };
                if satisfied {
                    continue;
                }
                let Some(frame) = frames.get(&target).copied() else {
                    continue;
                };
                let locks = locked.entry(target).or_insert([-1.0; 4]);
                let priority = constraint.priority;
                let margins = self.view_ext(target).layout_margins;
                let mut f = frame;
                fn apply(
                    locks: &mut [f32; 4],
                    priority: f32,
                    component: usize,
                    value: f32,
                    f: &mut CGRect,
                ) -> bool {
                    if locks[component] > priority && locks[component] > 0.0 {
                        return false;
                    }
                    let new = match component {
                        0 => CGRect::new(value, f.y(), f.width(), f.height()),
                        1 => CGRect::new(f.x(), value, f.width(), f.height()),
                        2 => CGRect::new(f.x(), f.y(), value.max(0.0), f.height()),
                        _ => CGRect::new(f.x(), f.y(), f.width(), value.max(0.0)),
                    };
                    let differs = (new.x() - f.x()).abs() > 0.001
                        || (new.y() - f.y()).abs() > 0.001
                        || (new.width() - f.width()).abs() > 0.001
                        || (new.height() - f.height()).abs() > 0.001;
                    *f = new;
                    locks[component] = priority;
                    differs
                }
                match constraint.first.attribute {
                    7 => {
                        changed |= apply(locks, priority, 2, rhs, &mut f);
                    }
                    8 => {
                        changed |= apply(locks, priority, 3, rhs, &mut f);
                    }
                    1 => {
                        changed |= apply(locks, priority, 0, rhs, &mut f);
                    }
                    3 => {
                        changed |= apply(locks, priority, 1, rhs, &mut f);
                    }
                    2 => {
                        if locks[2] >= 0.0 {
                            changed |= apply(locks, priority, 0, rhs - f.width(), &mut f);
                        } else if locks[0] >= 0.0 {
                            changed |= apply(locks, priority, 2, rhs - f.x(), &mut f);
                        }
                    }
                    4 => {
                        if locks[3] >= 0.0 {
                            changed |= apply(locks, priority, 1, rhs - f.height(), &mut f);
                        } else if locks[1] >= 0.0 {
                            changed |= apply(locks, priority, 3, rhs - f.y(), &mut f);
                        }
                    }
                    9 => {
                        if locks[2] >= 0.0 {
                            changed |= apply(locks, priority, 0, rhs - f.width() / 2.0, &mut f);
                        } else if locks[0] >= 0.0 {
                            changed |= apply(locks, priority, 2, 2.0 * (rhs - f.x()), &mut f);
                        }
                    }
                    10 => {
                        if locks[3] >= 0.0 {
                            changed |= apply(locks, priority, 1, rhs - f.height() / 2.0, &mut f);
                        } else if locks[1] >= 0.0 {
                            changed |= apply(locks, priority, 3, 2.0 * (rhs - f.y()), &mut f);
                        }
                    }
                    5 | 17 => {
                        // leading (margin variant adds the margin)
                        let margin = if constraint.first.attribute == 17 { margins.1 } else { 0.0 };
                        if rtl {
                            if locks[2] >= 0.0 {
                                changed |= apply(locks, priority, 0, rhs - margin - f.width(), &mut f);
                            } else if locks[0] >= 0.0 {
                                changed |= apply(locks, priority, 2, rhs - margin - f.x(), &mut f);
                            }
                        } else {
                            changed |= apply(locks, priority, 0, rhs - margin, &mut f);
                        }
                    }
                    6 | 18 => {
                        let margin = if constraint.first.attribute == 18 { margins.3 } else { 0.0 };
                        if rtl {
                            changed |= apply(locks, priority, 0, rhs + margin, &mut f);
                        } else if locks[2] >= 0.0 {
                            changed |= apply(locks, priority, 0, rhs + margin - f.width(), &mut f);
                        } else if locks[0] >= 0.0 {
                            changed |= apply(locks, priority, 2, rhs + margin - f.x(), &mut f);
                        }
                    }
                    13 => {
                        changed |= apply(locks, priority, 0, rhs - margins.1, &mut f);
                    }
                    14 => {
                        if locks[2] >= 0.0 {
                            changed |= apply(locks, priority, 0, rhs + margins.3 - f.width(), &mut f);
                        } else if locks[0] >= 0.0 {
                            changed |= apply(locks, priority, 2, rhs + margins.3 - f.x(), &mut f);
                        }
                    }
                    15 => {
                        changed |= apply(locks, priority, 1, rhs - margins.0, &mut f);
                    }
                    16 => {
                        if locks[3] >= 0.0 {
                            changed |= apply(locks, priority, 1, rhs + margins.2 - f.height(), &mut f);
                        } else if locks[1] >= 0.0 {
                            changed |= apply(locks, priority, 3, rhs + margins.2 - f.y(), &mut f);
                        }
                    }
                    19 => {
                        if locks[2] >= 0.0 {
                            let inner = f.width() - margins.1 - margins.3;
                            changed |= apply(locks, priority, 0, rhs - margins.1 - inner / 2.0, &mut f);
                        } else if locks[0] >= 0.0 {
                            changed |= apply(
                                locks,
                                priority,
                                2,
                                2.0 * (rhs - f.x() - margins.1) + margins.1 + margins.3,
                                &mut f,
                            );
                        }
                    }
                    20 => {
                        if locks[3] >= 0.0 {
                            let inner = f.height() - margins.0 - margins.2;
                            changed |= apply(locks, priority, 1, rhs - margins.0 - inner / 2.0, &mut f);
                        } else if locks[1] >= 0.0 {
                            changed |= apply(
                                locks,
                                priority,
                                3,
                                2.0 * (rhs - f.y() - margins.0) + margins.0 + margins.2,
                                &mut f,
                            );
                        }
                    }
                    11 => {
                        let offset = self.baseline_offset(target, f.height(), true);
                        changed |= apply(locks, priority, 1, rhs - offset, &mut f);
                    }
                    12 => {
                        let offset = self.baseline_offset(target, f.height(), false);
                        changed |= apply(locks, priority, 1, rhs - offset, &mut f);
                    }
                    _ => {}
                }
                frames.insert(target, f);
            }
            if !changed {
                break;
            }
        }
    }

    /// The right-hand side of a constraint: multiplier times
    /// the second attribute plus the constant.
    fn constraint_rhs(
        &self,
        constraint: &ConstraintState,
        superview: ViewId,
        superview_frame: CGRect,
        frames: &HashMap<ViewId, CGRect>,
    ) -> Option<f32> {
        match constraint.second {
            None => Some(constraint.constant as f32),
            Some(second) => {
                let value = self.attr_value(second, superview, superview_frame, frames)?;
                Some((constraint.multiplier * value as f64 + constraint.constant) as f32)
            }
        }
    }

    /// The current value of an anchor attribute in superview
    /// coordinates.
    fn attr_value(
        &self,
        anchor: AnchorState,
        superview: ViewId,
        superview_frame: CGRect,
        frames: &HashMap<ViewId, CGRect>,
    ) -> Option<f32> {
        let frame = match anchor.owner {
            AnchorOwner::View(view) if view == superview => {
                CGRect::new(0.0, 0.0, superview_frame.width(), superview_frame.height())
            }
            AnchorOwner::View(view) => *frames.get(&view)?,
            AnchorOwner::Guide(guide) => {
                let state = self.wave2.guides.get(&guide)?;
                if state.owning_view == Some(superview) || state.frame.width() > 0.0 {
                    state.frame
                } else {
                    CGRect::new(0.0, 0.0, superview_frame.width(), superview_frame.height())
                }
            }
            AnchorOwner::Controller(_) => return None,
        };
        let margins = match anchor.owner {
            AnchorOwner::View(view) => self.view_ext(view).layout_margins,
            _ => (0.0, 0.0, 0.0, 0.0),
        };
        let rtl = self.wave2.app.layout_direction == 1;
        let value = match anchor.attribute {
            1 => frame.x(),
            2 => frame.max_x(),
            3 => frame.y(),
            4 => frame.max_y(),
            5 => {
                if rtl {
                    frame.max_x()
                } else {
                    frame.x()
                }
            }
            6 => {
                if rtl {
                    frame.x()
                } else {
                    frame.max_x()
                }
            }
            7 => frame.width(),
            8 => frame.height(),
            9 => frame.x() + frame.width() / 2.0,
            10 => frame.y() + frame.height() / 2.0,
            11 => {
                let view = match anchor.owner {
                    AnchorOwner::View(v) => v,
                    _ => return Some(frame.max_y()),
                };
                frame.y() + self.baseline_offset(view, frame.height(), true)
            }
            12 => {
                let view = match anchor.owner {
                    AnchorOwner::View(v) => v,
                    _ => return Some(frame.y()),
                };
                frame.y() + self.baseline_offset(view, frame.height(), false)
            }
            13 => frame.x() + margins.1,
            14 => frame.max_x() - margins.3,
            15 => frame.y() + margins.0,
            16 => frame.max_y() - margins.2,
            17 => {
                if rtl {
                    frame.max_x() - margins.3
                } else {
                    frame.x() + margins.1
                }
            }
            18 => {
                if rtl {
                    frame.x() + margins.1
                } else {
                    frame.max_x() - margins.3
                }
            }
            19 => frame.x() + margins.1 + (frame.width() - margins.1 - margins.3) / 2.0,
            20 => frame.y() + margins.0 + (frame.height() - margins.0 - margins.2) / 2.0,
            _ => return None,
        };
        Some(value)
    }

    /// Autoresizing: adjust a child frame for a superview
    /// size change by its autoresizing mask.
    fn autoresize_child(&self, child: ViewId, old_size: (f32, f32), new_size: (f32, f32)) -> CGRect {
        let frame = self.views.get(&child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
        let mask = self.view_ext(child).autoresizing_mask;
        let dw = new_size.0 - old_size.0;
        let dh = new_size.1 - old_size.1;
        if dw == 0.0 && dh == 0.0 {
            return frame;
        }
        // Flexible margins and size share the delta in
        // proportion to their current sizes.
        let (mut x, mut w) = (frame.x(), frame.width());
        let left_margin = frame.x();
        let right_margin = old_size.0 - frame.max_x();
        let mut flex_total = 0.0f32;
        if mask & 1 != 0 {
            flex_total += left_margin.max(1.0);
        }
        if mask & 2 != 0 {
            flex_total += w.max(1.0);
        }
        if mask & 4 != 0 {
            flex_total += right_margin.max(1.0);
        }
        if flex_total > 0.0 {
            if mask & 1 != 0 {
                x += dw * left_margin.max(1.0) / flex_total;
            }
            if mask & 2 != 0 {
                w = (w + dw * w.max(1.0) / flex_total).max(0.0);
            }
        }
        let (mut y, mut h) = (frame.y(), frame.height());
        let top_margin = frame.y();
        let bottom_margin = old_size.1 - frame.max_y();
        let mut flex_total_v = 0.0f32;
        if mask & 8 != 0 {
            flex_total_v += top_margin.max(1.0);
        }
        if mask & 16 != 0 {
            flex_total_v += h.max(1.0);
        }
        if mask & 32 != 0 {
            flex_total_v += bottom_margin.max(1.0);
        }
        if flex_total_v > 0.0 {
            if mask & 8 != 0 {
                y += dh * top_margin.max(1.0) / flex_total_v;
            }
            if mask & 16 != 0 {
                h = (h + dh * h.max(1.0) / flex_total_v).max(0.0);
            }
        }
        CGRect::new(x, y, w, h)
    }

    /// Compute laid-out frames for the subtree at `root`.
    /// Pure: reads stored frames, applies stack layout,
    /// constraints, autoresizing, and container layout.
    pub fn layout_frames(&self, root: ViewId) -> HashMap<ViewId, CGRect> {
        let mut frames = HashMap::new();
        if let Some(view) = self.views.get(&root) {
            frames.insert(root, view.frame);
        }
        self.layout_subtree(root, &mut frames);
        frames
    }

    fn layout_subtree(&self, view: ViewId, frames: &mut HashMap<ViewId, CGRect>) {
        let Some(state) = self.views.get(&view) else {
            return;
        };
        let frame = frames.get(&view).copied().unwrap_or(state.frame);
        // Seed children with stored frames, autoresized when
        // this view's size changed since the last layout pass.
        let ext = self.view_ext(view);
        let old_size = ext.last_super_size;
        let new_size = (frame.width(), frame.height());
        for child in &state.subviews {
            let child_frame = if ext.autoresizes_subviews
                && old_size != (0.0, 0.0)
                && old_size != new_size
                && self.view_ext(*child).translates_autoresizing
            {
                self.autoresize_child(*child, old_size, new_size)
            } else {
                self.views.get(child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
            };
            // Seed only: frames a parent level's specialized
            // layout already computed (cell content, container
            // chrome) win over stored frames.
            frames.entry(*child).or_insert(child_frame);
        }
        // Container layout (nav/tab/split/page/alert) sets
        // chrome and content frames.
        containers::layout_container(self, view, frame, frames);
        // Stack layout for arranged subviews. SwiftUI-managed
        // stacks carry final frames from the SwiftUI layout
        // engine and are skipped.
        if self.stacks.contains_key(&view)
            && self.views.get(&view).map(|v| v.tag).unwrap_or(0)
                != crate::SWIFTUI_MANAGED_STACK_TAG
        {
            for (child, child_frame) in self.stack_layout_frames(view, frame) {
                frames.insert(child, child_frame);
            }
        }
        // Constraint solving for this level.
        self.solve_constraints(view, frame, frames);
        // Table and collection cell frames.
        if self.tables.contains_key(&view) {
            controls::layout_table_cells(self, view, frame, frames);
        }
        if self.collections.contains_key(&view) {
            controls::layout_collection_cells(self, view, frame, frames);
        }
        let children = state.subviews.clone();
        for child in &children {
            self.layout_subtree(*child, frames);
        }
    }

    /// Run a layout pass: write computed frames back, update
    /// scroll content sizes, and queue layout callbacks.
    pub fn layout_pass(&mut self, root: ViewId) {
        let frames = self.layout_frames(root);
        let mut changed: Vec<ViewId> = Vec::new();
        for (view, frame) in &frames {
            if let Some(state) = self.views.get_mut(view) {
                if state.frame != *frame {
                    state.set_frame(*frame);
                    changed.push(*view);
                }
            }
        }
        // Record superview sizes for autoresizing.
        let views: Vec<ViewId> = frames.keys().copied().collect();
        for view in &views {
            let size = frames[view];
            self.view_ext_mut(*view).last_super_size = (size.width(), size.height());
        }
        // Scroll content sizes from laid-out children.
        for view in &views {
            if self.scroll_views.contains_key(view) {
                controls::update_scroll_content_size(self, *view, &frames);
            }
        }
        // Layout callbacks: views that changed or asked for
        // layout, and their controllers.
        let mut controllers: Vec<ControllerId> = Vec::new();
        for view in &views {
            let needs = self.view_ext(*view).needs_layout || changed.contains(view);
            if needs {
                self.wave2.queue(Wave2Event::LayoutSubviews { view: *view });
                if let Some(controller) = self.controller_of_view(*view) {
                    if !controllers.contains(&controller) {
                        controllers.push(controller);
                    }
                }
            }
            self.view_ext_mut(*view).needs_layout = false;
        }
        for controller in controllers {
            self.wave2
                .queue(Wave2Event::ViewWillLayoutSubviews { controller });
            self.wave2
                .queue(Wave2Event::ViewDidLayoutSubviews { controller });
        }
    }

    /// Mark a view and its ancestors as needing layout.
    pub fn set_needs_layout(&mut self, view: ViewId) {
        let mut current = Some(view);
        for _ in 0..256 {
            let Some(id) = current else { break };
            self.view_ext_mut(id).needs_layout = true;
            current = self.views.get(&id).and_then(|v| v.superview);
        }
    }

    /// The fitting size of a view under constraints.
    pub fn fitting_size(&self, view: ViewId, target: CGSize) -> CGSize {
        let intrinsic = self.intrinsic_size(view);
        let mut width = if target.width > 0.0 {
            target.width
        } else if intrinsic.width >= 0.0 {
            intrinsic.width
        } else {
            self.views.get(&view).map(|v| v.frame.width()).unwrap_or(0.0)
        };
        let mut height = if target.height > 0.0 {
            target.height
        } else if intrinsic.height >= 0.0 {
            intrinsic.height
        } else {
            self.views.get(&view).map(|v| v.frame.height()).unwrap_or(0.0)
        };
        // Constraints on the view itself (width/height
        // constants) win over the intrinsic size.
        let mut constraints: Vec<ConstraintState> = Vec::new();
        if let Some(parent) = self.views.get(&view).and_then(|v| v.superview) {
            for id in &self.view_ext(parent).constraints {
                if let Some(c) = self.wave2.constraints.get(id) {
                    constraints.push(c.clone());
                }
            }
        }
        for id in &self.view_ext(view).constraints {
            if let Some(c) = self.wave2.constraints.get(id) {
                constraints.push(c.clone());
            }
        }
        for constraint in &constraints {
            if !constraint.active {
                continue;
            }
            if let AnchorOwner::View(owner) = constraint.first.owner {
                if owner == view && constraint.second.is_none() {
                    match constraint.first.attribute {
                        7 => width = constraint.constant as f32,
                        8 => height = constraint.constant as f32,
                        _ => {}
                    }
                }
            }
        }
        CGSize::new(width.max(0.0), height.max(0.0))
    }

    /// Core view/controller/window dispatch (Wave 2).
    fn dispatch_core_value(
        &mut self,
        class_name: &str,
        selector: &str,
        object: u64,
        args: &[DispatchArg],
    ) -> Option<Result<DispatchValue, UIKitError>> {
        let _ = class_name;
        let view = ViewId(object as u32);
        let controller = ControllerId(object as u32);
        let is_view = self.views.contains_key(&view);
        let is_controller = self.controllers.contains_key(&controller);
        let is_window = self.windows.contains_key(&WindowId(object as u32));
        match selector {
            // --- UIView geometry ---
            "setBounds:" if is_view => Some((|| {
                let bounds = arg::rect_at(args, 0, selector)?;
                let frame = self.view(view)?.frame;
                self.view_mut(view)?.set_frame(CGRect::new(
                    frame.x(),
                    frame.y(),
                    bounds.width(),
                    bounds.height(),
                ));
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            "setCenter:" if is_view => Some((|| {
                let center = arg::point_at(args, 0, selector)?;
                let frame = self.view(view)?.frame;
                self.view_mut(view)?.set_frame(CGRect::new(
                    center.x - frame.width() / 2.0,
                    center.y - frame.height() / 2.0,
                    frame.width(),
                    frame.height(),
                ));
                Ok(DispatchValue::Void)
            })()),
            "center" if is_view => Some((|| {
                let frame = self.view(view)?.frame;
                Ok(DispatchValue::Point(frame.center()))
            })()),
            "setTransform:" if is_view => Some((|| {
                let transform = arg::transform_at(args, 0, selector)?;
                self.view_ext_mut(view).transform = transform;
                Ok(DispatchValue::Void)
            })()),
            "transform" if is_view => Some(Ok(DispatchValue::Transform(
                self.view_ext(view).transform,
            ))),
            // --- hierarchy ---
            "insertSubview:atIndex:" if is_view => Some((|| {
                let child = ViewId(arg::object_at(args, 0, selector)? as u32);
                let index = arg::int_at(args, 1, selector)?;
                self.insert_subview(view, child, index)?;
                Ok(DispatchValue::Void)
            })()),
            "insertSubview:belowSubview:" if is_view => Some((|| {
                let child = ViewId(arg::object_at(args, 0, selector)? as u32);
                let sibling = ViewId(arg::object_at(args, 1, selector)? as u32);
                let index = self
                    .view(view)?
                    .subviews
                    .iter()
                    .position(|v| *v == sibling)
                    .unwrap_or(0);
                self.insert_subview(view, child, index as i64)?;
                Ok(DispatchValue::Void)
            })()),
            "insertSubview:aboveSubview:" if is_view => Some((|| {
                let child = ViewId(arg::object_at(args, 0, selector)? as u32);
                let sibling = ViewId(arg::object_at(args, 1, selector)? as u32);
                let index = self
                    .view(view)?
                    .subviews
                    .iter()
                    .position(|v| *v == sibling)
                    .map(|i| i + 1)
                    .unwrap_or_else(|| self.view(view).map(|v| v.subviews.len()).unwrap_or(0));
                self.insert_subview(view, child, index as i64)?;
                Ok(DispatchValue::Void)
            })()),
            "exchangeSubviewAtIndex:withSubviewAtIndex:" if is_view => Some((|| {
                let a = arg::int_at(args, 0, selector)?;
                let b = arg::int_at(args, 1, selector)?;
                let state = self.view_mut(view)?;
                let len = state.subviews.len();
                if a < 0 || b < 0 || a as usize >= len || b as usize >= len {
                    return Err(UIKitError::InvalidState("subview index out of range".into()));
                }
                state.subviews.swap(a as usize, b as usize);
                Ok(DispatchValue::Void)
            })()),
            "bringSubviewToFront:" if is_view => Some((|| {
                let child = ViewId(arg::object_at(args, 0, selector)? as u32);
                let state = self.view_mut(view)?;
                if let Some(pos) = state.subviews.iter().position(|v| *v == child) {
                    let moved = state.subviews.remove(pos);
                    state.subviews.push(moved);
                }
                Ok(DispatchValue::Void)
            })()),
            "sendSubviewToBack:" if is_view => Some((|| {
                let child = ViewId(arg::object_at(args, 0, selector)? as u32);
                let state = self.view_mut(view)?;
                if let Some(pos) = state.subviews.iter().position(|v| *v == child) {
                    let moved = state.subviews.remove(pos);
                    state.subviews.insert(0, moved);
                }
                Ok(DispatchValue::Void)
            })()),
            "removeFromSuperview" if is_view => Some((|| {
                self.remove_view_from_superview(view)?;
                Ok(DispatchValue::Void)
            })()),
            "subviews" if is_view => Some((|| {
                let subs = self.view(view)?.subviews.clone();
                Ok(DispatchValue::Objects(
                    subs.iter().map(|v| v.0 as u64).collect(),
                ))
            })()),
            "superview" if is_view => Some((|| {
                Ok(DispatchValue::Object(
                    self.view(view)?.superview.map(|v| v.0 as u64).unwrap_or(0),
                ))
            })()),
            "window" if is_view => Some((|| {
                Ok(DispatchValue::Object(
                    self.window_of(view).map(|v| v.0 as u64).unwrap_or(0),
                ))
            })()),
            "isDescendantOfView:" if is_view => Some((|| {
                let ancestor = ViewId(arg::object_at(args, 0, selector)? as u32);
                let mut current = Some(view);
                let mut found = false;
                for _ in 0..256 {
                    let Some(id) = current else { break };
                    if id == ancestor {
                        found = true;
                        break;
                    }
                    current = self.views.get(&id).and_then(|v| v.superview);
                }
                Ok(DispatchValue::Int(found as u64))
            })()),
            "viewWithTag:" if is_view => Some((|| {
                let tag = arg::int_at(args, 0, selector)? as i32;
                Ok(DispatchValue::Object(
                    self.find_view_with_tag(view, tag).map(|v| v.0 as u64).unwrap_or(0),
                ))
            })()),
            "didAddSubview:" | "willRemoveSubview:" | "willMoveToSuperview:"
            | "didMoveToSuperview" | "willMoveToWindow:" | "didMoveToWindow" if is_view => {
                // Default implementations do nothing; guest
                // overrides run through the bridge chain walk.
                Some(Ok(DispatchValue::Void))
            }
            // --- appearance ---
            "isHidden" if is_view => Some((|| Ok(DispatchValue::Int(self.view(view)?.hidden as u64)))()),
            "setOpaque:" if is_view => Some((|| {
                let opaque = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).opaque = opaque;
                Ok(DispatchValue::Void)
            })()),
            "isOpaque" if is_view => Some(Ok(DispatchValue::Int(self.view_ext(view).opaque as u64))),
            "setClipsToBounds:" if is_view => Some((|| {
                let clips = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).clips_to_bounds = clips;
                Ok(DispatchValue::Void)
            })()),
            "clipsToBounds" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).clips_to_bounds as u64)))
            }
            "setContentMode:" if is_view => Some((|| {
                let mode = arg::int_at(args, 0, selector)?;
                self.view_ext_mut(view).content_mode = mode;
                Ok(DispatchValue::Void)
            })()),
            "contentMode" if is_view => Some(Ok(DispatchValue::Int(self.view_ext(view).content_mode as u64))),
            "setTintColor:" if is_view => Some((|| {
                let handle = arg::object_at(args, 0, selector)?;
                let color = if handle == 0 {
                    None
                } else {
                    Some(self.resolve_color(handle, self.effective_traits(view).style).ok_or(UIKitError::UnknownObject(handle))?)
                };
                self.view_ext_mut(view).tint_color = color;
                self.wave2.queue(Wave2Event::TintChanged { view });
                Ok(DispatchValue::Void)
            })()),
            "tintColor" if is_view => Some((|| {
                let tint = self.effective_tint(view);
                Ok(DispatchValue::Object(self.register_color(tint)))
            })()),
            "setTintAdjustmentMode:" if is_view => Some((|| {
                let _mode = arg::int_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "tintAdjustmentMode" if is_view => Some(Ok(DispatchValue::Int(0))),
            "setUserInteractionEnabled:" if is_view => Some((|| {
                let enabled = arg::bool_at(args, 0, selector)?;
                self.view_mut(view)?.user_interaction_enabled = enabled;
                Ok(DispatchValue::Void)
            })()),
            "isUserInteractionEnabled" if is_view => Some((|| {
                Ok(DispatchValue::Int(self.view(view)?.user_interaction_enabled as u64))
            })()),
            "setMultipleTouchEnabled:" if is_view => Some((|| {
                let enabled = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).multiple_touch = enabled;
                Ok(DispatchValue::Void)
            })()),
            "isMultipleTouchEnabled" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).multiple_touch as u64)))
            }
            "setExclusiveTouch:" if is_view => Some((|| {
                let exclusive = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).exclusive_touch = exclusive;
                Ok(DispatchValue::Void)
            })()),
            "isExclusiveTouch" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).exclusive_touch as u64)))
            }
            "setSemanticContentAttribute:" if is_view => Some((|| {
                let value = arg::int_at(args, 0, selector)?;
                self.view_ext_mut(view).semantic_content = value;
                Ok(DispatchValue::Void)
            })()),
            "semanticContentAttribute" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).semantic_content as u64)))
            }
            "effectiveUserInterfaceLayoutDirection" if is_view => {
                Some(Ok(DispatchValue::Int(self.wave2.app.layout_direction as u64)))
            }
            "setNeedsDisplay" if is_view => Some((|| {
                let ext = self.view_ext_mut(view);
                ext.needs_display = true;
                ext.draw_cache = None;
                Ok(DispatchValue::Void)
            })()),
            "setNeedsDisplayInRect:" if is_view => Some((|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                let ext = self.view_ext_mut(view);
                ext.needs_display = true;
                ext.draw_cache = None;
                Ok(DispatchValue::Void)
            })()),
            "drawRect:" if is_view => Some(Ok(DispatchValue::Void)),
            "drawRect:forViewPrintFormatter:" if is_view => Some(Ok(DispatchValue::Void)),
            "drawViewHierarchyInRect:afterScreenUpdates:" if is_view => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let _after = arg::bool_at(args, 1, selector)?;
                if self.wave2.graphics_stack.is_empty() {
                    return Ok(DispatchValue::Int(0));
                }
                let frames = self.layout_frames(view);
                let mut ctx = self.wave2.graphics_stack.pop().unwrap();
                let scale_x = ctx.width as f32 / rect.width().max(1.0);
                let scale_y = ctx.height as f32 / rect.height().max(1.0);
                ctx.save_state();
                ctx.scale_ctm(scale_x, scale_y);
                ctx.translate_ctm(-rect.x(), -rect.y());
                let _ = draw::draw_hierarchy_frames(self, view, &mut ctx, &frames, &mut |_, _, _| false);
                ctx.restore_state();
                self.wave2.graphics_stack.push(ctx);
                Ok(DispatchValue::Int(1))
            })()),
            "snapshotViewAfterScreenUpdates:" if is_view => Some((|| {
                let _after = arg::bool_at(args, 0, selector)?;
                let image = self.snapshot_image(view)?;
                let handle = self.alloc_aux("UIImage");
                self.wave2.images.insert(
                    handle,
                    ImageState {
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
                    },
                );
                Ok(DispatchValue::Object(handle))
            })()),
            "resizableSnapshotViewFromRect:afterScreenUpdates:withCapInsets:" if is_view => Some((|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                let _after = arg::bool_at(args, 1, selector)?;
                let insets = arg::insets_at(args, 2, selector)?;
                let image = self.snapshot_image(view)?;
                let handle = self.alloc_aux("UIImage");
                self.wave2.images.insert(
                    handle,
                    ImageState {
                        image,
                        scale: 1.0,
                        orientation: 0,
                        rendering_mode: 0,
                        cap_insets: insets,
                        resizing_mode: 1,
                        alignment_insets: (0.0, 0.0, 0.0, 0.0),
                        symbol: None,
                        tint: None,
                        name: String::new(),
                    },
                );
                Ok(DispatchValue::Object(handle))
            })()),
            "setContentScaleFactor:" if is_view => Some((|| {
                let factor = arg::number_at(args, 0, selector)?;
                self.view_mut(view)?.layer.contents_scale = factor as f32;
                Ok(DispatchValue::Void)
            })()),
            "contentScaleFactor" if is_view => Some((|| {
                Ok(DispatchValue::Double(self.view(view)?.layer.contents_scale as f64))
            })()),
            "setClearsContextBeforeDrawing:" if is_view => Some((|| {
                let _clears = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "clearsContextBeforeDrawing" if is_view => Some(Ok(DispatchValue::Int(1))),
            "layer" if is_view => Some((|| {
                Ok(DispatchValue::Object(view.0 as u64))
            })()),
            "setContentStretch:" if is_view => Some((|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "contentStretch" if is_view => Some(Ok(DispatchValue::Rect(CGRect::new(0.0, 0.0, 1.0, 1.0)))),
            "setContentCompressionResistancePriority:forAxis:" if is_view => Some((|| {
                let priority = arg::number_at(args, 0, selector)? as f32;
                let axis = arg::int_at(args, 1, selector)?;
                let ext = self.view_ext_mut(view);
                if axis == 0 {
                    ext.compression_h = priority;
                } else {
                    ext.compression_v = priority;
                }
                Ok(DispatchValue::Void)
            })()),
            "contentCompressionResistancePriorityForAxis:" if is_view => Some((|| {
                let axis = arg::int_at(args, 0, selector)?;
                let ext = self.view_ext(view);
                Ok(DispatchValue::Double(if axis == 0 {
                    ext.compression_h
                } else {
                    ext.compression_v
                } as f64))
            })()),
            "setContentHuggingPriority:forAxis:" if is_view => Some((|| {
                let priority = arg::number_at(args, 0, selector)? as f32;
                let axis = arg::int_at(args, 1, selector)?;
                let ext = self.view_ext_mut(view);
                if axis == 0 {
                    ext.hugging_h = priority;
                } else {
                    ext.hugging_v = priority;
                }
                Ok(DispatchValue::Void)
            })()),
            "contentHuggingPriorityForAxis:" if is_view => Some((|| {
                let axis = arg::int_at(args, 0, selector)?;
                let ext = self.view_ext(view);
                Ok(DispatchValue::Double(if axis == 0 { ext.hugging_h } else { ext.hugging_v } as f64))
            })()),
            "intrinsicContentSize" if is_view => Some(Ok(DispatchValue::Size(self.intrinsic_size(view)))),
            "sizeThatFits:" if is_view => Some((|| {
                let size = arg::size_at(args, 0, selector)?;
                Ok(DispatchValue::Size(self.size_that_fits(view, size)))
            })()),
            "sizeToFit" if is_view => Some((|| {
                let frame = self.view(view)?.frame;
                let size = self.size_that_fits(view, CGSize::new(f32::INFINITY, f32::INFINITY));
                self.view_mut(view)?.set_frame(CGRect::new(frame.x(), frame.y(), size.width, size.height));
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            "systemLayoutSizeFittingSize:" if is_view => Some((|| {
                let size = arg::size_at(args, 0, selector)?;
                Ok(DispatchValue::Size(self.fitting_size(view, size)))
            })()),
            "systemLayoutSizeFittingSize:withHorizontalFittingPriority:verticalFittingPriority:" if is_view => Some((|| {
                let size = arg::size_at(args, 0, selector)?;
                let _h = arg::number_at(args, 1, selector)?;
                let _v = arg::number_at(args, 2, selector)?;
                Ok(DispatchValue::Size(self.fitting_size(view, size)))
            })()),
            "invalidateIntrinsicContentSize" if is_view => Some((|| {
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            // --- layout ---
            "setAutoresizesSubviews:" if is_view => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).autoresizes_subviews = value;
                Ok(DispatchValue::Void)
            })()),
            "autoresizesSubviews" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).autoresizes_subviews as u64)))
            }
            "setAutoresizingMask:" if is_view => Some((|| {
                let mask = arg::int_at(args, 0, selector)?;
                self.view_ext_mut(view).autoresizing_mask = mask as u64;
                Ok(DispatchValue::Void)
            })()),
            "autoresizingMask" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).autoresizing_mask)))
            }
            "layoutSubviews" if is_view => Some(Ok(DispatchValue::Void)),
            "setNeedsLayout" if is_view => Some((|| {
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            "layoutIfNeeded" if is_view => Some((|| {
                let root = self.window_of(view).unwrap_or(view);
                self.layout_pass(root);
                Ok(DispatchValue::Void)
            })()),
            "layoutMargins" if is_view => Some((|| {
                let m = self.view_ext(view).layout_margins;
                Ok(DispatchValue::Insets(m.0, m.1, m.2, m.3))
            })()),
            "setLayoutMargins:" if is_view => Some((|| {
                let insets = arg::insets_at(args, 0, selector)?;
                self.view_ext_mut(view).layout_margins = insets;
                self.wave2.queue(Wave2Event::LayoutSubviews { view });
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            "directionalLayoutMargins" if is_view => Some((|| {
                let m = self.view_ext(view).directional_margins;
                Ok(DispatchValue::Insets(m.0, m.1, m.2, m.3))
            })()),
            "setDirectionalLayoutMargins:" if is_view => Some((|| {
                let insets = arg::insets_at(args, 0, selector)?;
                self.view_ext_mut(view).directional_margins = insets;
                self.set_needs_layout(view);
                Ok(DispatchValue::Void)
            })()),
            "preservesSuperviewLayoutMargins" if is_view => Some(Ok(DispatchValue::Int(0))),
            "setPreservesSuperviewLayoutMargins:" if is_view => Some((|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "insetsLayoutMarginsFromSafeArea" if is_view => Some(Ok(DispatchValue::Int(1))),
            "setInsetsLayoutMarginsFromSafeArea:" if is_view => Some((|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "safeAreaInsets" if is_view => Some((|| {
                let insets = self.safe_area_insets(view);
                Ok(DispatchValue::Insets(insets.0, insets.1, insets.2, insets.3))
            })()),
            "safeAreaLayoutGuide" if is_view => Some((|| {
                Ok(DispatchValue::Object(self.guide_for(view, "safeArea")))
            })()),
            "layoutMarginsGuide" if is_view => Some((|| {
                Ok(DispatchValue::Object(self.guide_for(view, "layoutMargins")))
            })()),
            "readableContentGuide" if is_view => Some((|| {
                Ok(DispatchValue::Object(self.guide_for(view, "readableContent")))
            })()),
            "addLayoutGuide:" if is_view => Some((|| {
                let guide = arg::object_at(args, 0, selector)?;
                if let Some(state) = self.wave2.guides.get_mut(&guide) {
                    state.owning_view = Some(view);
                }
                let ext = self.view_ext_mut(view);
                if !ext.guides.contains(&guide) {
                    ext.guides.push(guide);
                }
                Ok(DispatchValue::Void)
            })()),
            "removeLayoutGuide:" if is_view => Some((|| {
                let guide = arg::object_at(args, 0, selector)?;
                if let Some(state) = self.wave2.guides.get_mut(&guide) {
                    state.owning_view = None;
                }
                self.view_ext_mut(view).guides.retain(|g| *g != guide);
                Ok(DispatchValue::Void)
            })()),
            "layoutGuides" if is_view => Some(Ok(DispatchValue::Objects(self.view_ext(view).guides.clone()))),
            "addConstraint:" if is_view => Some((|| {
                let constraint = arg::object_at(args, 0, selector)?;
                self.register_constraint(view, constraint, true);
                Ok(DispatchValue::Void)
            })()),
            "addConstraints:" if is_view => Some((|| {
                for constraint in arg::objects_at(args, 0, selector)? {
                    self.register_constraint(view, constraint, true);
                }
                Ok(DispatchValue::Void)
            })()),
            "removeConstraint:" if is_view => Some((|| {
                let constraint = arg::object_at(args, 0, selector)?;
                self.register_constraint(view, constraint, false);
                Ok(DispatchValue::Void)
            })()),
            "removeConstraints:" if is_view => Some((|| {
                for constraint in arg::objects_at(args, 0, selector)? {
                    self.register_constraint(view, constraint, false);
                }
                Ok(DispatchValue::Void)
            })()),
            "constraints" if is_view => Some(Ok(DispatchValue::Objects(self.view_ext(view).constraints.clone()))),
            "constraintsAffectingLayoutForAxis:" if is_view => Some((|| {
                let axis = arg::int_at(args, 0, selector)?;
                let mut out = Vec::new();
                let mut current = Some(view);
                for _ in 0..64 {
                    let Some(id) = current else { break };
                    for constraint_id in &self.view_ext(id).constraints {
                        if let Some(c) = self.wave2.constraints.get(constraint_id) {
                            let horizontal = matches!(c.first.attribute, 1 | 2 | 5 | 6 | 7 | 9 | 13 | 14 | 17 | 18 | 19);
                            if (axis == 0) == horizontal {
                                out.push(*constraint_id);
                            }
                        }
                    }
                    current = self.views.get(&id).and_then(|v| v.superview);
                }
                Ok(DispatchValue::Objects(out))
            })()),
            "setTranslatesAutoresizingMaskIntoConstraints:" if is_view => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.view_ext_mut(view).translates_autoresizing = value;
                Ok(DispatchValue::Void)
            })()),
            "translatesAutoresizingMaskIntoConstraints" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).translates_autoresizing as u64)))
            }
            "hasAmbiguousLayout" if is_view => Some((|| {
                Ok(DispatchValue::Int(self.view_ext(view).ambiguous as u64))
            })()),
            "exerciseAmbiguityInLayout" if is_view => Some((|| {
                let frame = self.view(view)?.frame;
                let shift = if self.view_ext(view).ambiguous { 8.0 } else { -8.0 };
                self.view_mut(view)?.set_frame(CGRect::new(
                    frame.x() + shift,
                    frame.y(),
                    frame.width(),
                    frame.height(),
                ));
                Ok(DispatchValue::Void)
            })()),
            "alignmentRectForFrame:" if is_view => Some((|| {
                let frame = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Rect(frame))
            })()),
            "frameForAlignmentRect:" if is_view => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Rect(rect))
            })()),
            "alignmentRectInsets" if is_view => Some(Ok(DispatchValue::Insets(0.0, 0.0, 0.0, 0.0))),
            "viewForFirstBaselineLayout" | "viewForLastBaselineLayout" | "viewForBaselineLayout"
            | "forBaselineLayout" | "forFirstBaselineLayout" | "forLastBaselineLayout" if is_view => {
                Some(Ok(DispatchValue::Object(view.0 as u64)))
            }
            "leftAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 1)))),
            "rightAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 2)))),
            "topAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 3)))),
            "bottomAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 4)))),
            "leadingAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 5)))),
            "trailingAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 6)))),
            "widthAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 7)))),
            "heightAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 8)))),
            "centerXAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 9)))),
            "centerYAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 10)))),
            "firstBaselineAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 12)))),
            "lastBaselineAnchor" if is_view => Some(Ok(DispatchValue::Object(self.anchor_for(view, 11)))),
            // --- conversion ---
            "convertPoint:toView:" if is_view => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let target = arg::object_at(args, 1, selector)?;
                let window_point = self.point_to_window(view, point);
                let result = if target == 0 {
                    window_point
                } else {
                    self.point_from_window(ViewId(target as u32), window_point)
                };
                Ok(DispatchValue::Point(result))
            })()),
            "convertPoint:fromView:" if is_view => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let source = arg::object_at(args, 1, selector)?;
                let window_point = if source == 0 {
                    point
                } else {
                    self.point_to_window(ViewId(source as u32), point)
                };
                Ok(DispatchValue::Point(self.point_from_window(view, window_point)))
            })()),
            "convertRect:toView:" if is_view => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let target = arg::object_at(args, 1, selector)?;
                let origin = self.point_to_window(view, rect.origin);
                let result_origin = if target == 0 {
                    origin
                } else {
                    self.point_from_window(ViewId(target as u32), origin)
                };
                Ok(DispatchValue::Rect(CGRect::new(
                    result_origin.x,
                    result_origin.y,
                    rect.width(),
                    rect.height(),
                )))
            })()),
            "convertRect:fromView:" if is_view => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let source = arg::object_at(args, 1, selector)?;
                let origin = if source == 0 {
                    rect.origin
                } else {
                    self.point_to_window(ViewId(source as u32), rect.origin)
                };
                let result_origin = self.point_from_window(view, origin);
                Ok(DispatchValue::Rect(CGRect::new(
                    result_origin.x,
                    result_origin.y,
                    rect.width(),
                    rect.height(),
                )))
            })()),
            "hitTest:withEvent:" if is_view => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let _event = arg::object_at(args, 1, selector).unwrap_or(0);
                let window_point = self.point_to_window(view, point);
                let root = self.window_of(view).unwrap_or(view);
                Ok(DispatchValue::Object(
                    self.hit_test(root, window_point).map(|v| v.0 as u64).unwrap_or(0),
                ))
            })()),
            "pointInside:withEvent:" if is_view => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let _event = arg::object_at(args, 1, selector).unwrap_or(0);
                let bounds = self.view(view)?.bounds();
                Ok(DispatchValue::Int(bounds.contains(point) as u64))
            })()),
            // --- gestures and interactions ---
            "addGestureRecognizer:" if is_view => Some((|| {
                let gesture = arg::object_at(args, 0, selector)?;
                misc::attach_gesture(self, view, gesture)?;
                Ok(DispatchValue::Void)
            })()),
            "removeGestureRecognizer:" if is_view => Some((|| {
                let gesture = arg::object_at(args, 0, selector)?;
                misc::detach_gesture(self, view, gesture);
                Ok(DispatchValue::Void)
            })()),
            "gestureRecognizers" if is_view => Some(Ok(DispatchValue::Objects(self.view_ext(view).gestures.clone()))),
            "setGestureRecognizers:" if is_view => Some((|| {
                for gesture in self.view_ext(view).gestures.clone() {
                    misc::detach_gesture(self, view, gesture);
                }
                for gesture in arg::objects_at(args, 0, selector)? {
                    misc::attach_gesture(self, view, gesture)?;
                }
                Ok(DispatchValue::Void)
            })()),
            "addInteraction:" if is_view => Some((|| {
                let interaction = arg::object_at(args, 0, selector)?;
                let ext = self.view_ext_mut(view);
                if !ext.interactions.contains(&interaction) {
                    ext.interactions.push(interaction);
                }
                Ok(DispatchValue::Void)
            })()),
            "removeInteraction:" if is_view => Some((|| {
                let interaction = arg::object_at(args, 0, selector)?;
                self.view_ext_mut(view).interactions.retain(|i| *i != interaction);
                Ok(DispatchValue::Void)
            })()),
            "interactions" if is_view => Some(Ok(DispatchValue::Objects(self.view_ext(view).interactions.clone()))),
            "setInteractions:" if is_view => Some((|| {
                let interactions = arg::objects_at(args, 0, selector)?;
                self.view_ext_mut(view).interactions = interactions;
                Ok(DispatchValue::Void)
            })()),
            // --- traits ---
            "traitCollection" if is_view => Some((|| {
                let traits = self.effective_traits(view);
                Ok(DispatchValue::Object(self.register_traits(traits)))
            })()),
            "traitCollectionDidChange:" if is_view => Some(Ok(DispatchValue::Void)),
            "overrideUserInterfaceStyle" if is_view => {
                Some(Ok(DispatchValue::Int(self.view_ext(view).override_style as u64)))
            }
            "setOverrideUserInterfaceStyle:" if is_view => Some((|| {
                let style = arg::int_at(args, 0, selector)?;
                self.view_ext_mut(view).override_style = style;
                self.wave2.queue(Wave2Event::TraitChanged { view });
                Ok(DispatchValue::Void)
            })()),
            "tintColorDidChange" | "layoutMarginsDidChange" | "safeAreaInsetsDidChange" if is_view => {
                Some(Ok(DispatchValue::Void))
            }
            "endEditing:" if is_view => Some((|| {
                let _force = arg::bool_at(args, 0, selector)?;
                let resigned = self.end_editing_in(view);
                Ok(DispatchValue::Int(resigned as u64))
            })()),
            "setRestorationIdentifier:" if is_view => Some((|| {
                let identifier = arg::text_at(args, 0, selector)?;
                self.view_ext_mut(view).restoration_id = identifier;
                Ok(DispatchValue::Void)
            })()),
            "restorationIdentifier" if is_view => Some((|| {
                let identifier = self.view_ext(view).restoration_id;
                if identifier.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(identifier))
                }
            })()),
            "setRestorationClass:" => Some((|| {
                let class = match args.first() {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    Some(DispatchArg::Object(o)) => self
                        .objc
                        .class(crate::ClassId(*o as u32))
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                    _ => String::new(),
                };
                if is_view {
                    self.view_ext_mut(view).restoration_class = class;
                } else if is_controller {
                    self.controller_ext_mut(controller).restoration_class = class;
                }
                Ok(DispatchValue::Void)
            })()),
            "restorationClass" => Some((|| {
                let class = if is_view {
                    self.view_ext(view).restoration_class
                } else if is_controller {
                    self.controller_ext(controller).restoration_class
                } else {
                    String::new()
                };
                if class.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Object(
                        self.objc.class_id(&class).map(|c| c.0 as u64).unwrap_or(0),
                    ))
                }
            })()),
            "encodeRestorableStateWithCoder:" | "decodeRestorableStateWithCoder:" | "encodeWithCoder:" if is_view => {
                Some(Ok(DispatchValue::Void))
            }
            "initWithCoder:" if is_view => Some(Ok(DispatchValue::Object(object))),
            "addMotionEffect:" if is_view => Some((|| {
                let effect = arg::object_at(args, 0, selector)?;
                let ext = self.view_ext_mut(view);
                if !ext.motion_effects.contains(&effect) {
                    ext.motion_effects.push(effect);
                }
                Ok(DispatchValue::Void)
            })()),
            "removeMotionEffect:" if is_view => Some((|| {
                let effect = arg::object_at(args, 0, selector)?;
                self.view_ext_mut(view).motion_effects.retain(|e| *e != effect);
                Ok(DispatchValue::Void)
            })()),
            "motionEffects" if is_view => Some(Ok(DispatchValue::Objects(self.view_ext(view).motion_effects.clone()))),
            "setMotionEffects:" if is_view => Some((|| {
                let effects = arg::objects_at(args, 0, selector)?;
                self.view_ext_mut(view).motion_effects = effects;
                Ok(DispatchValue::Void)
            })()),
            "setFocusGroupIdentifier:" if is_view => Some((|| {
                let identifier = arg::text_at(args, 0, selector)?;
                self.view_ext_mut(view).focus_group = identifier;
                Ok(DispatchValue::Void)
            })()),
            "focusGroupIdentifier" if is_view => Some((|| {
                let identifier = self.view_ext(view).focus_group;
                if identifier.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(identifier))
                }
            })()),
            "canBecomeFocused" if is_view => Some((|| {
                let state = self.view(view)?;
                Ok(DispatchValue::Int((state.user_interaction_enabled && !state.hidden) as u64))
            })()),
            "isFocused" if is_view => Some(Ok(DispatchValue::Int(0))),
            "setFocusEffect:" if is_view => Some((|| {
                let _effect = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "focusEffect" if is_view => Some(Ok(DispatchValue::Object(0))),
            "preferredFocusEnvironments" if is_view => Some(Ok(DispatchValue::Objects(vec![object]))),
            "shouldUpdateFocusInContext:" if is_view => Some(Ok(DispatchValue::Int(1))),
            "didUpdateFocusInContext:withAnimationCoordinator:" if is_view => Some(Ok(DispatchValue::Void)),
            "setNeedsFocusUpdate" | "updateFocusIfNeeded" if is_view => Some(Ok(DispatchValue::Void)),
            "focusGroupPriority" if is_view => Some(Ok(DispatchValue::Int(0))),
            "setFocusGroupPriority:" if is_view => Some((|| {
                let _priority = arg::int_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "focusItemContainer" if is_view => Some(Ok(DispatchValue::Object(object))),
            "parentFocusEnvironment" if is_view => Some((|| {
                Ok(DispatchValue::Object(
                    self.view(view)?.superview.map(|v| v.0 as u64).unwrap_or(0),
                ))
            })()),
            "focusItemsInRect:" if is_view => Some((|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Objects(vec![object]))
            })()),
            "setCornerConfiguration:" if is_view => Some((|| {
                let _config = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "cornerConfiguration" if is_view => Some(Ok(DispatchValue::Object(0))),
            "effectiveRadiusCorner:" if is_view => Some((|| {
                let _corner = arg::int_at(args, 0, selector)?;
                Ok(DispatchValue::Double(self.view(view)?.layer.corner_radius as f64))
            })()),
            "barOnEdge:extent:" if is_view => Some((|| {
                let _edge = arg::int_at(args, 0, selector)?;
                let _extent = arg::rect_at(args, 1, selector)?;
                Ok(DispatchValue::Object(0))
            })()),
            "directionalEdgeInsetsForLayoutRegion:" if is_view => Some((|| {
                let _region = arg::object_at(args, 0, selector)?;
                let margins = self.view_ext(view).directional_margins;
                Ok(DispatchValue::Insets(margins.0, margins.1, margins.2, margins.3))
            })()),
            "edgeInsetsForLayoutRegion:" if is_view => Some((|| {
                let _region = arg::object_at(args, 0, selector)?;
                let margins = self.view_ext(view).layout_margins;
                Ok(DispatchValue::Insets(margins.0, margins.1, margins.2, margins.3))
            })()),
            "appliedContentSizeCategoryLimitsDescription" if is_view => Some(Ok(DispatchValue::Text(String::new()))),
            "appEntityUIElementProvider" if is_view => Some(Ok(DispatchValue::Object(0))),
            "division" if is_view => Some(Ok(DispatchValue::Double(0.0))),
            // --- responder chain (views, controllers, windows) ---
            "nextResponder" => Some((|| {
                Ok(DispatchValue::Object(self.next_responder(object)))
            })()),
            "canBecomeFirstResponder" => Some((|| {
                Ok(DispatchValue::Int(self.can_become_first_responder(object) as u64))
            })()),
            "becomeFirstResponder" => Some((|| {
                Ok(DispatchValue::Int(self.become_first_responder_object(object) as u64))
            })()),
            "canResignFirstResponder" => Some(Ok(DispatchValue::Int(1))),
            "resignFirstResponder" => Some((|| {
                Ok(DispatchValue::Int(self.resign_first_responder_object(object) as u64))
            })()),
            "isFirstResponder" => Some((|| {
                Ok(DispatchValue::Int(self.is_first_responder_object(object) as u64))
            })()),
            "inputView" => Some((|| {
                let r = self.responder_input(object, false);
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            })()),
            "inputAccessoryView" => Some((|| {
                let r = self.responder_input(object, true);
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            })()),
            "inputAssistantItem" => Some(Ok(DispatchValue::Object(0))),
            "undoManager" => Some(Ok(DispatchValue::Object(0))),
            "touchesBegan:withEvent:" if is_view => Some((|| {
                self.touches_began(view)?;
                Ok(DispatchValue::Void)
            })()),
            "touchesMoved:withEvent:" if is_view => Some((|| {
                self.touches_moved(view)?;
                Ok(DispatchValue::Void)
            })()),
            "touchesEnded:withEvent:" if is_view => Some((|| {
                self.touches_ended(view)?;
                Ok(DispatchValue::Void)
            })()),
            "touchesCancelled:withEvent:" if is_view => Some((|| {
                self.touches_cancelled(view)?;
                Ok(DispatchValue::Void)
            })()),
            "touchesEstimatedPropertiesUpdated:" => Some(Ok(DispatchValue::Void)),
            "motionBegan:withEvent:" | "motionEnded:withEvent:" | "motionCancelled:withEvent:" => {
                Some(Ok(DispatchValue::Void))
            }
            "pressesBegan:withEvent:" | "pressesChanged:withEvent:" | "pressesEnded:withEvent:"
            | "pressesCancelled:withEvent:" | "remoteControlReceivedWithEvent:" => {
                Some(Ok(DispatchValue::Void))
            }
            "targetForAction:withSender:" => Some((|| {
                let action = match args.first() {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => return Err(arg::err(selector)),
                };
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Object(self.target_for_action(object, &action)))
            })()),
            "canPerformAction:withSender:" => Some((|| {
                let action = match args.first() {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => return Err(arg::err(selector)),
                };
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Int(self.can_perform_action(object, &action) as u64))
            })()),
            "buildMenuWithBuilder:" | "validateCommand:" | "reloadInputViews" => {
                Some(Ok(DispatchValue::Void))
            }
            "textInputContextIdentifier" => Some(Ok(DispatchValue::Object(0))),
            "textInputMode" => Some(Ok(DispatchValue::Object(0))),
            "hasText" if is_view => Some((|| {
                Ok(DispatchValue::Int(controls::text_input_has_text(self, view) as u64))
            })()),
            "insertText:" if is_view => Some((|| {
                let text = arg::text_at(args, 0, selector)?;
                controls::text_input_insert(self, view, &text);
                Ok(DispatchValue::Void)
            })()),
            "deleteBackward" if is_view => Some((|| {
                controls::text_input_delete_backward(self, view);
                Ok(DispatchValue::Void)
            })()),
            "hasText" => Some(Ok(DispatchValue::Int(0))),
            "insertText:" => Some(Ok(DispatchValue::Void)),
            "deleteBackward" => Some(Ok(DispatchValue::Void)),
            "accessibilityLabel" | "setAccessibilityLabel:" | "accessibilityValue"
            | "setAccessibilityValue:" | "accessibilityHint" | "setAccessibilityHint:"
            | "accessibilityIdentifier" | "setAccessibilityIdentifier:"
            | "isAccessibilityElement" | "setIsAccessibilityElement:" | "accessibilityTraits"
            | "setAccessibilityTraits:" | "accessibilityElementsHidden"
            | "setAccessibilityElementsHidden:" | "accessibilityViewIsModal"
            | "setAccessibilityViewIsModal:" | "shouldGroupAccessibilityChildren"
            | "setShouldGroupAccessibilityChildren:" | "accessibilityCustomActions"
            | "setAccessibilityCustomActions:" | "accessibilityCustomRotors"
            | "setAccessibilityCustomRotors:" | "accessibilityIgnoresInvertColors"
            | "setAccessibilityIgnoresInvertColors:" | "accessibilityRespondsToUserInteraction"
            | "accessibilityContainer" | "setAccessibilityContainer:" | "accessibilityFrame"
            | "setAccessibilityFrame:" | "accessibilityActivationPoint"
            | "setAccessibilityActivationPoint:" | "accessibilityPath" | "setAccessibilityPath:"
            | "accessibilityLanguage" | "setAccessibilityLanguage:" | "accessibilityTextualContext"
            | "setAccessibilityTextualContext:" | "accessibilityUserInputLabels"
            | "setAccessibilityUserInputLabels:" | "accessibilityAttributedLabel"
            | "setAccessibilityAttributedLabel:" | "accessibilityAttributedValue"
            | "setAccessibilityAttributedValue:" | "accessibilityAttributedHint"
            | "setAccessibilityAttributedHint:" | "accessibilityNavigationStyle"
            | "setAccessibilityNavigationStyle:" | "accessibilityDirectTouchOptions"
            | "setAccessibilityDirectTouchOptions:" | "accessibilityCustomContent"
            | "setAccessibilityCustomContent:" | "accessibilityElements"
            | "setAccessibilityElements:" | "accessibilityHeaderElements"
            | "setAccessibilityHeaderElements:" | "accessibilityElementCount"
            | "accessibilityElementAtIndex:" | "indexOfAccessibilityElement:"
            | "accessibilityActivate" | "accessibilityIncrement" | "accessibilityDecrement"
            | "accessibilityScroll:" | "accessibilityPerformEscape"
            | "accessibilityPerformMagicTap" | "accessibilityElementDidBecomeFocused"
            | "accessibilityElementDidLoseFocus" => {
                self.accessibility_dispatch(object, selector, args)
            }
            // --- UIViewController ---
            "initWithNibName:bundle:" if is_controller => Some((|| {
                let nib = arg::text_at(args, 0, selector).unwrap_or_default();
                self.controller_ext_mut(controller).nib_name = nib;
                Ok(DispatchValue::Object(object))
            })()),
            "initWithCoder:" if is_controller => Some(Ok(DispatchValue::Object(object))),
            "loadView" if is_controller => Some((|| {
                if self.controllers.get(&controller).and_then(|c| c.view).is_none() {
                    let view = self.alloc_view("UIView")?;
                    self.init_with_frame(view, main_screen_bounds())?;
                    if let Some(state) = self.controllers.get_mut(&controller) {
                        state.view = Some(view);
                    }
                }
                Ok(DispatchValue::Void)
            })()),
            "viewWillDisappear:" if is_controller => Some((|| {
                self.controller_mut(controller)?.view_will_disappear();
                Ok(DispatchValue::Void)
            })()),
            "viewDidDisappear:" if is_controller => Some((|| {
                self.controller_mut(controller)?.view_did_disappear();
                Ok(DispatchValue::Void)
            })()),
            "viewWillLayoutSubviews" if is_controller => Some(Ok(DispatchValue::Void)),
            "viewDidLayoutSubviews" if is_controller => Some(Ok(DispatchValue::Void)),
            "viewWillTransitionToSize:withTransitionCoordinator:" if is_controller => Some((|| {
                let _size = arg::size_at(args, 0, selector)?;
                let _coordinator = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })()),
            "traitCollectionDidChange:" if is_controller => Some(Ok(DispatchValue::Void)),
            "willTransitionToTraitCollection:withTransitionCoordinator:" if is_controller => Some((|| {
                let _traits = arg::object_at(args, 0, selector)?;
                let _coordinator = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })()),
            "viewIfLoaded" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    self.controllers
                        .get(&controller)
                        .and_then(|c| c.view)
                        .map(|v| v.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "isViewLoaded" if is_controller => Some((|| {
                Ok(DispatchValue::Int(
                    self.controllers
                        .get(&controller)
                        .map(|c| c.view.is_some())
                        .unwrap_or(false) as u64,
                ))
            })()),
            "loadViewIfNeeded" if is_controller => Some((|| {
                containers::load_controller_view(self, controller)?;
                Ok(DispatchValue::Void)
            })()),
            "viewRespectsSystemMinimumLayoutMargins" if is_controller => Some(Ok(DispatchValue::Int(1))),
            "setViewRespectsSystemMinimumLayoutMargins:" if is_controller => Some((|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "title" if is_controller => Some((|| {
                let title = self.controller_ext(controller).title;
                if title.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(title))
                }
            })()),
            "setTitle:" if is_controller => Some((|| {
                let title = arg::text_at(args, 0, selector)?;
                self.controller_ext_mut(controller).title = title;
                Ok(DispatchValue::Void)
            })()),
            "navigationItem" if is_controller => Some((|| {
                Ok(DispatchValue::Object(containers::navigation_item_for(self, controller)))
            })()),
            "tabBarItem" if is_controller => Some((|| {
                Ok(DispatchValue::Object(containers::tab_bar_item_for(self, controller)))
            })()),
            "setTabBarItem:" if is_controller => Some((|| {
                let item = arg::object_at(args, 0, selector)?;
                self.controller_ext_mut(controller).tab_item = item;
                Ok(DispatchValue::Void)
            })()),
            "navigationController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    containers::ancestor_nav_controller(self, controller)
                        .map(|n| n.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "tabBarController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    containers::ancestor_tab_controller(self, controller)
                        .map(|t| t.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "splitViewController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    containers::ancestor_split_controller(self, controller)
                        .map(|s| s.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "parentViewController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    self.controller_ext(controller)
                        .parent
                        .map(|c| c.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "childViewControllers" if is_controller => Some((|| {
                let children = self.controller_ext(controller).children;
                Ok(DispatchValue::Objects(children.iter().map(|c| c.0 as u64).collect()))
            })()),
            "addChildViewController:" if is_controller => Some((|| {
                let child = ControllerId(arg::object_at(args, 0, selector)? as u32);
                containers::add_child_controller(self, controller, child)?;
                Ok(DispatchValue::Void)
            })()),
            "removeFromParentViewController" if is_controller => Some((|| {
                containers::remove_from_parent(self, controller)?;
                Ok(DispatchValue::Void)
            })()),
            "willMoveToParentViewController:" if is_controller => Some((|| {
                let _parent = arg::object_at(args, 0, selector)?;
                self.controller_ext_mut(controller).moving_to_parent = true;
                Ok(DispatchValue::Void)
            })()),
            "didMoveToParentViewController:" if is_controller => Some((|| {
                let _parent = arg::object_at(args, 0, selector)?;
                self.controller_ext_mut(controller).moving_to_parent = false;
                Ok(DispatchValue::Void)
            })()),
            "presentingViewController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    self.controller_ext(controller)
                        .presenting
                        .map(|c| c.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "presentedViewController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    self.controller_ext(controller)
                        .presented
                        .map(|c| c.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "presentViewController:animated:completion:" if is_controller => Some((|| {
                let presented = ControllerId(arg::object_at(args, 0, selector)? as u32);
                let animated = arg::bool_at(args, 1, selector)?;
                let completion = arg::object_at(args, 2, selector).unwrap_or(0);
                containers::present_controller(self, controller, presented, animated)?;
                self.wave2.queue(Wave2Event::PresentationFinished {
                    controller: presented,
                    completion,
                });
                Ok(DispatchValue::Void)
            })()),
            "dismissViewControllerAnimated:completion:" if is_controller => Some((|| {
                let animated = arg::bool_at(args, 0, selector)?;
                let completion = arg::object_at(args, 1, selector).unwrap_or(0);
                let target = self
                    .controller_ext(controller)
                    .presented
                    .unwrap_or(controller);
                containers::dismiss_controller(self, controller, animated)?;
                self.wave2.queue(Wave2Event::PresentationFinished {
                    controller: target,
                    completion,
                });
                Ok(DispatchValue::Void)
            })()),
            "modalPresentationStyle" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).modal_style as u64)))
            }
            "setModalPresentationStyle:" if is_controller => Some((|| {
                let style = arg::int_at(args, 0, selector)?;
                self.controller_ext_mut(controller).modal_style = style;
                Ok(DispatchValue::Void)
            })()),
            "modalTransitionStyle" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).transition_style as u64)))
            }
            "setModalTransitionStyle:" if is_controller => Some((|| {
                let style = arg::int_at(args, 0, selector)?;
                self.controller_ext_mut(controller).transition_style = style;
                Ok(DispatchValue::Void)
            })()),
            "definesPresentationContext" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).defines_presentation_context as u64)))
            }
            "setDefinesPresentationContext:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).defines_presentation_context = value;
                Ok(DispatchValue::Void)
            })()),
            "providesPresentationContextTransitionStyle" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).provides_presentation_context_style as u64)))
            }
            "setProvidesPresentationContextTransitionStyle:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).provides_presentation_context_style = value;
                Ok(DispatchValue::Void)
            })()),
            "modalInPopover" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).modal_in_popover as u64)))
            }
            "setModalInPopover:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).modal_in_popover = value;
                Ok(DispatchValue::Void)
            })()),
            "isModalInPresentation" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).is_modal_in_presentation as u64)))
            }
            "setIsModalInPresentation:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).is_modal_in_presentation = value;
                Ok(DispatchValue::Void)
            })()),
            "popoverPresentationController" if is_controller => Some((|| {
                Ok(DispatchValue::Object(containers::popover_for(self, controller)))
            })()),
            "transitionCoordinator" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "isBeingPresented" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).being_presented as u64)))
            }
            "isBeingDismissed" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).being_dismissed as u64)))
            }
            "isMovingToParentViewController" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).moving_to_parent as u64)))
            }
            "isMovingFromParentViewController" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).moving_from_parent as u64)))
            }
            "beginAppearanceTransition:animated:" if is_controller => Some((|| {
                let appearing = arg::bool_at(args, 0, selector)?;
                let _animated = arg::bool_at(args, 1, selector)?;
                containers::begin_appearance(self, controller, appearing);
                Ok(DispatchValue::Void)
            })()),
            "endAppearanceTransition" if is_controller => Some((|| {
                containers::end_appearance(self, controller);
                Ok(DispatchValue::Void)
            })()),
            "shouldAutomaticallyForwardAppearanceMethods" if is_controller => Some(Ok(DispatchValue::Int(1))),
            "showViewController:sender:" if is_controller => Some((|| {
                let target = ControllerId(arg::object_at(args, 0, selector)? as u32);
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                containers::show_controller(self, controller, target, false)?;
                Ok(DispatchValue::Void)
            })()),
            "showDetailViewController:sender:" if is_controller => Some((|| {
                let target = ControllerId(arg::object_at(args, 0, selector)? as u32);
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                containers::show_controller(self, controller, target, true)?;
                Ok(DispatchValue::Void)
            })()),
            "targetViewControllerForAction:sender:" if is_controller => Some((|| {
                let _action = match args.first() {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => return Err(arg::err(selector)),
                };
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Object(object))
            })()),
            "setEditing:animated:" if is_controller => Some((|| {
                let editing = arg::bool_at(args, 0, selector)?;
                let _animated = arg::bool_at(args, 1, selector)?;
                self.controller_ext_mut(controller).editing = editing;
                Ok(DispatchValue::Void)
            })()),
            "isEditing" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).editing as u64)))
            }
            "setEditing:" if is_controller => Some((|| {
                let editing = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).editing = editing;
                Ok(DispatchValue::Void)
            })()),
            "editButtonItem" if is_controller => Some((|| {
                Ok(DispatchValue::Object(containers::edit_button_item_for(self, controller)))
            })()),
            "toolbarItems" if is_controller => Some((|| {
                let items = self.controller_ext(controller).toolbar_items;
                if items.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Objects(items))
                }
            })()),
            "setToolbarItems:" if is_controller => Some((|| {
                let items = arg::objects_at(args, 0, selector)?;
                self.controller_ext_mut(controller).toolbar_items = items;
                Ok(DispatchValue::Void)
            })()),
            "setToolbarItems:animated:" if is_controller => Some((|| {
                let items = arg::objects_at(args, 0, selector)?;
                let _animated = arg::bool_at(args, 1, selector)?;
                self.controller_ext_mut(controller).toolbar_items = items;
                Ok(DispatchValue::Void)
            })()),
            "hidesBottomBarWhenPushed" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).hides_bottom_bar_when_pushed as u64)))
            }
            "setHidesBottomBarWhenPushed:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).hides_bottom_bar_when_pushed = value;
                Ok(DispatchValue::Void)
            })()),
            "extendedLayoutIncludesOpaqueBars" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).extended_layout_opaque_bars as u64)))
            }
            "setExtendedLayoutIncludesOpaqueBars:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).extended_layout_opaque_bars = value;
                Ok(DispatchValue::Void)
            })()),
            "edgesForExtendedLayout" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).edges_for_extended_layout)))
            }
            "setEdgesForExtendedLayout:" if is_controller => Some((|| {
                let edges = arg::int_at(args, 0, selector)?;
                self.controller_ext_mut(controller).edges_for_extended_layout = edges as u64;
                Ok(DispatchValue::Void)
            })()),
            "automaticallyAdjustsScrollViewInsets" if is_controller => Some(Ok(DispatchValue::Int(1))),
            "setAutomaticallyAdjustsScrollViewInsets:" if is_controller => Some((|| {
                let _value = arg::bool_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "additionalSafeAreaInsets" if is_controller => Some((|| {
                let insets = self.controller_ext(controller).additional_safe_area_insets;
                Ok(DispatchValue::Insets(insets.0, insets.1, insets.2, insets.3))
            })()),
            "setAdditionalSafeAreaInsets:" if is_controller => Some((|| {
                let insets = arg::insets_at(args, 0, selector)?;
                self.controller_ext_mut(controller).additional_safe_area_insets = insets;
                Ok(DispatchValue::Void)
            })()),
            "overrideUserInterfaceStyle" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).override_style as u64)))
            }
            "setOverrideUserInterfaceStyle:" if is_controller => Some((|| {
                let style = arg::int_at(args, 0, selector)?;
                self.controller_ext_mut(controller).override_style = style;
                if let Some(view) = self.controllers.get(&controller).and_then(|c| c.view) {
                    self.wave2.queue(Wave2Event::TraitChanged { view });
                }
                Ok(DispatchValue::Void)
            })()),
            "preferredStatusBarStyle" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).status_bar_style as u64)))
            }
            "prefersStatusBarHidden" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).status_bar_hidden as u64)))
            }
            "preferredStatusBarUpdateAnimation" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).status_bar_animation as u64)))
            }
            "setNeedsStatusBarAppearanceUpdate" if is_controller => Some(Ok(DispatchValue::Void)),
            "childViewControllerForStatusBarStyle" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "childViewControllerForStatusBarHidden" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "supportedInterfaceOrientations" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).supported_orientations)))
            }
            "preferredInterfaceOrientationForPresentation" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).preferred_orientation as u64)))
            }
            "shouldAutorotate" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).should_autorotate as u64)))
            }
            "prefersHomeIndicatorAutoHidden" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).home_indicator_hidden as u64)))
            }
            "setNeedsUpdateOfHomeIndicatorAutoHidden" if is_controller => Some(Ok(DispatchValue::Void)),
            "preferredScreenEdgesDeferringSystemGestures" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).screen_edges_deferring)))
            }
            "setNeedsUpdateOfScreenEdgesDeferringSystemGestures" if is_controller => Some(Ok(DispatchValue::Void)),
            "childViewControllerForScreenEdgesDeferringSystemGestures" if is_controller => {
                Some(Ok(DispatchValue::Object(0)))
            }
            "childViewControllerForHomeIndicatorAutoHidden" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "preferredContentSize" if is_controller => Some((|| {
                let size = self.controller_ext(controller).preferred_content_size;
                Ok(DispatchValue::Size(CGSize::new(size.0, size.1)))
            })()),
            "setPreferredContentSize:" if is_controller => Some((|| {
                let size = arg::size_at(args, 0, selector)?;
                self.controller_ext_mut(controller).preferred_content_size = (size.width, size.height);
                Ok(DispatchValue::Void)
            })()),
            "nibName" if is_controller => Some((|| {
                let nib = self.controller_ext(controller).nib_name;
                if nib.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(nib))
                }
            })()),
            "nibBundle" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "storyboard" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "restorationIdentifier" if is_controller => Some((|| {
                let identifier = self.controller_ext(controller).restoration_id;
                if identifier.is_empty() {
                    Ok(DispatchValue::Object(0))
                } else {
                    Ok(DispatchValue::Text(identifier))
                }
            })()),
            "setRestorationIdentifier:" if is_controller => Some((|| {
                let identifier = arg::text_at(args, 0, selector)?;
                self.controller_ext_mut(controller).restoration_id = identifier;
                Ok(DispatchValue::Void)
            })()),

            "encodeRestorableStateWithCoder:" | "decodeRestorableStateWithCoder:" if is_controller => {
                Some(Ok(DispatchValue::Void))
            }
            "userActivity" if is_controller => Some((|| {
                let r = self.controller_ext(controller).user_activity;
                Ok(if r.guest { DispatchValue::Guest(r.id) } else { DispatchValue::Object(r.id) })
            })()),
            "setUserActivity:" if is_controller => Some((|| {
                let r = arg::ref_at(args, 0, selector)?;
                self.controller_ext_mut(controller).user_activity = r;
                Ok(DispatchValue::Void)
            })()),
            "updateUserActivityState:" | "restoreUserActivityState:" if is_controller => Some((|| {
                let _activity = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "applicationFinishedRestoringState" if is_controller => Some(Ok(DispatchValue::Void)),
            "contentUnavailableConfiguration" if is_controller => {
                Some(Ok(DispatchValue::Object(self.controller_ext(controller).content_unavailable_configuration)))
            }
            "setContentUnavailableConfiguration:" if is_controller => Some((|| {
                let config = arg::object_at(args, 0, selector)?;
                self.controller_ext_mut(controller).content_unavailable_configuration = config;
                Ok(DispatchValue::Void)
            })()),
            "traitCollection" if is_controller => Some((|| {
                let traits = match self.controllers.get(&controller).and_then(|c| c.view) {
                    Some(view) => self.effective_traits(view),
                    None => TraitState::default(),
                };
                Ok(DispatchValue::Object(self.register_traits(traits)))
            })()),
            "systemMinimumLayoutMargins" if is_controller => Some(Ok(DispatchValue::Insets(0.0, 20.0, 0.0, 20.0))),
            "setNeedsUpdateOfSupportedInterfaceOrientations" if is_controller => Some(Ok(DispatchValue::Void)),
            "viewLayoutMarginsDidChange" | "viewSafeAreaInsetsDidChange" if is_controller => {
                Some(Ok(DispatchValue::Void))
            }
            "preferredFocusEnvironments" if is_controller => Some(Ok(DispatchValue::Objects(vec![object]))),
            "setNeedsFocusUpdate" | "updateFocusIfNeeded" if is_controller => Some(Ok(DispatchValue::Void)),
            "shouldUpdateFocusInContext:" if is_controller => Some(Ok(DispatchValue::Int(1))),
            "didUpdateFocusInContext:withAnimationCoordinator:" if is_controller => Some(Ok(DispatchValue::Void)),
            "prepareForSegue:sender:" if is_controller => Some((|| {
                let _segue = arg::object_at(args, 0, selector)?;
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })()),
            "shouldPerformSegueWithIdentifier:sender:" if is_controller => Some((|| {
                let _identifier = arg::text_at(args, 0, selector)?;
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Int(1))
            })()),
            "performSegueWithIdentifier:sender:" if is_controller => Some((|| {
                let _identifier = arg::text_at(args, 0, selector)?;
                let _sender = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Void)
            })()),
            "unwindForSegue:towardsViewController:" if is_controller => Some((|| {
                let _segue = arg::object_at(args, 0, selector)?;
                let _towards = arg::object_at(args, 1, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "canPerformUnwindSegueAction:fromViewController:withSender:" if is_controller => Some((|| {
                let _action = match args.first() {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => return Err(arg::err(selector)),
                };
                let _from = arg::object_at(args, 1, selector)?;
                let _sender = arg::object_at(args, 2, selector).unwrap_or(0);
                Ok(DispatchValue::Int(0))
            })()),
            "allowedChildViewControllersForUnwindingFromSource:" if is_controller => Some((|| {
                let _source = arg::object_at(args, 0, selector)?;
                let children = self.controller_ext(controller).children;
                Ok(DispatchValue::Objects(children.iter().map(|c| c.0 as u64).collect()))
            })()),
            "childViewControllerContainingSegueSource:" if is_controller => Some((|| {
                let _source = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Object(0))
            })()),
            "segueForUnwindingToViewController:fromViewController:identifier:" if is_controller => Some((|| {
                let _to = arg::object_at(args, 0, selector)?;
                let _from = arg::object_at(args, 1, selector)?;
                let _identifier = arg::text_at(args, 2, selector).unwrap_or_default();
                Ok(DispatchValue::Object(0))
            })()),
            "transitionFromViewController:toViewController:duration:options:animations:completion:" if is_controller => Some((|| {
                let from = ControllerId(arg::object_at(args, 0, selector)? as u32);
                let to = ControllerId(arg::object_at(args, 1, selector)? as u32);
                let _duration = arg::number_at(args, 2, selector)?;
                let _options = arg::int_at(args, 3, selector)?;
                let _animations = arg::object_at(args, 4, selector).unwrap_or(0);
                let _completion = arg::object_at(args, 5, selector).unwrap_or(0);
                containers::transition_controllers(self, controller, from, to)?;
                Ok(DispatchValue::Void)
            })()),
            "attemptRotationToDeviceOrientation" if is_controller => Some(Ok(DispatchValue::Void)),
            "prefersPointerLocked" if is_controller => Some(Ok(DispatchValue::Int(0))),
            "setNeedsUpdateOfPrefersPointerLocked" if is_controller => Some(Ok(DispatchValue::Void)),
            "childViewControllerForPointerLock" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "requiresPointerLockForCurrentDevice" if is_controller => Some(Ok(DispatchValue::Int(0))),
            "setNeedsUpdateOfRequiresPointerLock" if is_controller => Some(Ok(DispatchValue::Void)),
            "wantsFullScreenLayout" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).wants_full_screen_layout as u64)))
            }
            "setWantsFullScreenLayout:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).wants_full_screen_layout = value;
                Ok(DispatchValue::Void)
            })()),
            "modalTransitionCapturesStatusBarAppearance" if is_controller => {
                Some(Ok(DispatchValue::Int(self.controller_ext(controller).modal_transition_captures_status_bar as u64)))
            }
            "setModalTransitionCapturesStatusBarAppearance:" if is_controller => Some((|| {
                let value = arg::bool_at(args, 0, selector)?;
                self.controller_ext_mut(controller).modal_transition_captures_status_bar = value;
                Ok(DispatchValue::Void)
            })()),
            "searchController" if is_controller => {
                Some(Ok(DispatchValue::Object(self.controller_ext(controller).search_controller)))
            }
            "setSearchController:" if is_controller => Some((|| {
                let search = arg::object_at(args, 0, selector)?;
                self.controller_ext_mut(controller).search_controller = search;
                Ok(DispatchValue::Void)
            })()),
            "focusGroupIdentifier" if is_controller => Some(Ok(DispatchValue::Object(0))),
            "setFocusGroupIdentifier:" if is_controller => Some((|| {
                let _identifier = arg::text_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "parentFocusEnvironment" if is_controller => Some((|| {
                Ok(DispatchValue::Object(
                    self.controller_ext(controller)
                        .parent
                        .map(|c| c.0 as u64)
                        .unwrap_or(0),
                ))
            })()),
            "focusItemContainer" if is_controller => Some(Ok(DispatchValue::Object(object))),
            "focusItemsInRect:" if is_controller => Some((|| {
                let _rect = arg::rect_at(args, 0, selector)?;
                Ok(DispatchValue::Objects(vec![object]))
            })()),
            "setNeedsUpdateOfTraitCollection" | "updateTraitCollection" if is_controller => {
                Some(Ok(DispatchValue::Void))
            }
            "registerForTraitChanges:handler:" if is_controller => Some((|| {
                let _traits = arg::objects_at(args, 0, selector).unwrap_or_default();
                let _handler = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Object(self.alloc_aux("UITraitChangeRegistration")))
            })()),
            "registerForTraitChanges:withTarget:action:" if is_controller => Some((|| {
                let _traits = arg::objects_at(args, 0, selector).unwrap_or_default();
                let _target = arg::object_at(args, 1, selector).unwrap_or(0);
                let _action = match args.get(2) {
                    Some(DispatchArg::Text(t)) => t.clone(),
                    _ => String::new(),
                };
                Ok(DispatchValue::Object(self.alloc_aux("UITraitChangeRegistration")))
            })()),
            "registerForTraitChanges:withHandler:" if is_controller => Some((|| {
                let _traits = arg::objects_at(args, 0, selector).unwrap_or_default();
                let _handler = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Object(self.alloc_aux("UITraitChangeRegistration")))
            })()),
            "unregisterForTraitChanges:" if is_controller => Some((|| {
                let _registration = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            // --- UIWindow ---
            "initWithWindowScene:" if is_window => Some((|| {
                let _scene = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Object(object))
            })()),
            "windowScene" if is_window => Some((|| {
                Ok(DispatchValue::Object(misc::default_scene(self)))
            })()),
            "setWindowScene:" if is_window => Some((|| {
                let _scene = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "makeKeyWindow" if is_window => Some((|| {
                self.wave2.key_window = object;
                Ok(DispatchValue::Void)
            })()),
            "resignKeyWindow" if is_window => Some((|| {
                if self.wave2.key_window == object {
                    self.wave2.key_window = 0;
                }
                Ok(DispatchValue::Void)
            })()),
            "isKeyWindow" if is_window => Some(Ok(DispatchValue::Int((self.wave2.key_window == object) as u64))),
            "windowLevel" if is_window => Some((|| {
                Ok(DispatchValue::Double(
                    self.windows.get(&WindowId(object as u32)).map(|w| w.level as f64).unwrap_or(0.0),
                ))
            })()),
            "setWindowLevel:" if is_window => Some((|| {
                let level = arg::number_at(args, 0, selector)?;
                if let Some(window) = self.windows.get_mut(&WindowId(object as u32)) {
                    window.level = level as f32;
                }
                Ok(DispatchValue::Void)
            })()),
            "screen" if is_window => Some(Ok(DispatchValue::Object(MAIN_SCREEN_HANDLE))),
            "setScreen:" if is_window => Some((|| {
                let _screen = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "coordinateSpace" if is_window => Some((|| {
                Ok(DispatchValue::Object(misc::coordinate_space_for(self, object)))
            })()),
            "sendEvent:" if is_window => Some((|| {
                let _event = arg::object_at(args, 0, selector)?;
                Ok(DispatchValue::Void)
            })()),
            "convertPoint:toWindow:" if is_window => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let _window = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Point(point))
            })()),
            "convertPoint:fromWindow:" if is_window => Some((|| {
                let point = arg::point_at(args, 0, selector)?;
                let _window = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Point(point))
            })()),
            "convertRect:toWindow:" if is_window => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let _window = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Rect(rect))
            })()),
            "convertRect:fromWindow:" if is_window => Some((|| {
                let rect = arg::rect_at(args, 0, selector)?;
                let _window = arg::object_at(args, 1, selector).unwrap_or(0);
                Ok(DispatchValue::Rect(rect))
            })()),
            "beginRotation" | "endRotation" if is_window => Some(Ok(DispatchValue::Void)),
            _ => None,
        }
    }

    /// Insert a subview at an index, queueing hierarchy
    /// callbacks.
    pub fn insert_subview(&mut self, parent: ViewId, child: ViewId, index: i64) -> Result<(), UIKitError> {
        if !self.views.contains_key(&parent) {
            return Err(UIKitError::UnknownView(parent.0));
        }
        if !self.views.contains_key(&child) {
            return Err(UIKitError::UnknownView(child.0));
        }
        if let Some(old) = self.views.get(&child).and_then(|v| v.superview) {
            if old != parent {
                self.remove_view_from_superview(child)?;
            }
        }
        self.wave2.queue(Wave2Event::WillMoveToSuperview {
            view: child,
            superview: Some(parent),
        });
        if let Some(c) = self.views.get_mut(&child) {
            c.superview = Some(parent);
        }
        let parent_view = self.views.get_mut(&parent).unwrap();
        parent_view.subviews.retain(|v| *v != child);
        let index = (index.max(0) as usize).min(parent_view.subviews.len());
        parent_view.subviews.insert(index, child);
        self.wave2.queue(Wave2Event::DidAddSubview { view: parent, subview: child });
        self.wave2.queue(Wave2Event::DidMoveToSuperview { view: child });
        if self.window_of(child).is_some() {
            self.wave2.queue(Wave2Event::DidMoveToWindow { view: child });
        }
        self.set_needs_layout(parent);
        Ok(())
    }

    /// Remove a view from its superview, queueing hierarchy
    /// callbacks.
    pub fn remove_view_from_superview(&mut self, view: ViewId) -> Result<(), UIKitError> {
        let parent = self.view(view)?.superview;
        if let Some(p) = parent {
            self.wave2.queue(Wave2Event::WillRemoveSubview { view: p, subview: view });
        }
        self.wave2.queue(Wave2Event::WillMoveToSuperview { view, superview: None });
        if let Some(p) = parent {
            if let Some(parent_view) = self.views.get_mut(&p) {
                parent_view.subviews.retain(|v| *v != view);
            }
        }
        if let Some(v) = self.views.get_mut(&view) {
            v.superview = None;
        }
        self.wave2.queue(Wave2Event::DidMoveToSuperview { view });
        self.wave2.queue(Wave2Event::DidMoveToWindow { view });
        Ok(())
    }

    fn find_view_with_tag(&self, root: ViewId, tag: i32) -> Option<ViewId> {
        let view = self.views.get(&root)?;
        if view.tag == tag {
            return Some(root);
        }
        for child in &view.subviews {
            if let Some(found) = self.find_view_with_tag(*child, tag) {
                return Some(found);
            }
        }
        None
    }

    /// The size a view wants within a proposed size.
    pub fn size_that_fits(&self, view: ViewId, size: CGSize) -> CGSize {
        if let Some(label) = self.labels.get(&view) {
            let ext = self.wave2.label_ext.get(&view).cloned().unwrap_or_default();
            let width = if size.width.is_finite() && size.width > 0.0 {
                size.width
            } else if ext.preferred_max_layout_width > 0.0 {
                ext.preferred_max_layout_width
            } else {
                f32::INFINITY
            };
            let layout = text::layout_label_text(self, label, &ext, width);
            return CGSize::new(layout.width, layout.height);
        }
        if self.buttons.contains_key(&view) {
            return controls::button_intrinsic_size(self, view);
        }
        if self.stacks.contains_key(&view) {
            return self.stack_intrinsic_size(view);
        }
        let intrinsic = self.intrinsic_size(view);
        let current = self.views.get(&view).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
        CGSize::new(
            if intrinsic.width >= 0.0 { intrinsic.width } else { current.width() },
            if intrinsic.height >= 0.0 { intrinsic.height } else { current.height() },
        )
    }

    /// Render a view subtree into an image at 1x.
    pub fn snapshot_image(&self, view: ViewId) -> Result<coregraphics::CGImage, UIKitError> {
        let frame = self.view(view)?.frame;
        let width = (frame.width().ceil() as usize).max(1);
        let height = (frame.height().ceil() as usize).max(1);
        let mut ctx = CGContext::new(width, height).map_err(|e| UIKitError::RenderError(e.to_string()))?;
        ctx.translate_ctm(-frame.x(), -frame.y());
        let frames = self.layout_frames(view);
        draw::draw_hierarchy_frames(self, view, &mut ctx, &frames, &mut |_, _, _| false)?;
        Ok(coregraphics::CGImage::from_context(&ctx))
    }

    /// A point in a view's coordinates, in window
    /// coordinates.
    pub fn point_to_window(&self, view: ViewId, point: CGPoint) -> CGPoint {
        let frames = HashMap::new();
        let frame = self.frame_in_window(view, &frames);
        CGPoint::new(frame.x() + point.x, frame.y() + point.y)
    }

    /// A window point in a view's coordinates.
    pub fn point_from_window(&self, view: ViewId, point: CGPoint) -> CGPoint {
        let frames = HashMap::new();
        let frame = self.frame_in_window(view, &frames);
        CGPoint::new(point.x - frame.x(), point.y - frame.y())
    }

    /// The guide handle for one of a view's built-in guides.
    pub fn guide_for(&mut self, view: ViewId, kind: &str) -> u64 {
        let identifier = format!("{kind}-{}", view.0);
        for (handle, guide) in &self.wave2.guides {
            if guide.identifier == identifier {
                return *handle;
            }
        }
        let handle = self.alloc_aux("UILayoutGuide");
        let frame = self.guide_frame(view, kind);
        self.wave2.guides.insert(
            handle,
            GuideState {
                owning_view: Some(view),
                identifier,
                frame,
            },
        );
        let ext = self.view_ext_mut(view);
        if !ext.guides.contains(&handle) {
            ext.guides.push(handle);
        }
        handle
    }

    /// A built-in guide's frame in view coordinates.
    pub fn guide_frame(&self, view: ViewId, kind: &str) -> CGRect {
        let frame = self.views.get(&view).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
        let bounds = CGRect::new(0.0, 0.0, frame.width(), frame.height());
        match kind {
            "safeArea" => {
                let insets = self.safe_area_insets(view);
                CGRect::new(
                    insets.1,
                    insets.0,
                    (frame.width() - insets.1 - insets.3).max(0.0),
                    (frame.height() - insets.0 - insets.2).max(0.0),
                )
            }
            "layoutMargins" => {
                let margins = self.view_ext(view).layout_margins;
                CGRect::new(
                    margins.1,
                    margins.0,
                    (frame.width() - margins.1 - margins.3).max(0.0),
                    (frame.height() - margins.0 - margins.2).max(0.0),
                )
            }
            "readableContent" => {
                let margins = self.view_ext(view).layout_margins;
                let width = (frame.width() - margins.1 - margins.3).min(672.0).max(0.0);
                CGRect::new(
                    (frame.width() - width) / 2.0,
                    margins.0,
                    width,
                    (frame.height() - margins.0 - margins.2).max(0.0),
                )
            }
            _ => bounds,
        }
    }

    /// The anchor handle for a view attribute.
    pub fn anchor_for(&mut self, view: ViewId, attribute: i64) -> u64 {
        for (handle, anchor) in &self.wave2.anchors {
            if anchor.owner == AnchorOwner::View(view) && anchor.attribute == attribute {
                return *handle;
            }
        }
        let class = match attribute {
            7 | 8 => "NSLayoutDimension",
            1 | 2 | 5 | 6 | 9 | 13 | 14 | 17 | 18 | 19 => "NSLayoutXAxisAnchor",
            _ => "NSLayoutYAxisAnchor",
        };
        let handle = self.alloc_aux(class);
        self.wave2.anchors.insert(
            handle,
            AnchorState {
                owner: AnchorOwner::View(view),
                attribute,
            },
        );
        handle
    }

    /// Register (or unregister) a constraint on a view.
    pub fn register_constraint(&mut self, view: ViewId, constraint: u64, add: bool) {
        if add {
            if let Some(state) = self.wave2.constraints.get_mut(&constraint) {
                state.active = true;
            }
            let ext = self.view_ext_mut(view);
            if !ext.constraints.contains(&constraint) {
                ext.constraints.push(constraint);
            }
        } else {
            if let Some(state) = self.wave2.constraints.get_mut(&constraint) {
                state.active = false;
            }
            self.view_ext_mut(view).constraints.retain(|c| *c != constraint);
        }
        self.set_needs_layout(view);
    }

    /// The common ancestor view of two anchor owners.
    pub fn common_ancestor(&self, a: AnchorOwner, b: Option<AnchorOwner>) -> Option<ViewId> {
        let view_of = |owner: AnchorOwner| -> Option<ViewId> {
            match owner {
                AnchorOwner::View(view) => Some(view),
                AnchorOwner::Guide(guide) => self.wave2.guides.get(&guide).and_then(|g| g.owning_view),
                AnchorOwner::Controller(controller) => {
                    self.controllers.get(&controller).and_then(|c| c.view)
                }
            }
        };
        let first = view_of(a)?;
        let Some(second_owner) = b else {
            return self.views.get(&first).and_then(|v| v.superview).or(Some(first));
        };
        let second = view_of(second_owner)?;
        let mut ancestors: Vec<ViewId> = Vec::new();
        let mut current = Some(first);
        for _ in 0..256 {
            let Some(id) = current else { break };
            ancestors.push(id);
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        let mut current = Some(second);
        for _ in 0..256 {
            let Some(id) = current else { break };
            if ancestors.contains(&id) {
                return Some(id);
            }
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        None
    }

    /// Register a trait collection object, returning its
    /// handle.
    pub fn register_traits(&mut self, traits: TraitState) -> u64 {
        let handle = self.alloc_aux("UITraitCollection");
        self.wave2.trait_objects.insert(handle, traits);
        handle
    }

    /// The next responder for an object handle: view ->
    /// controller or superview, controller -> parent or
    /// window, window -> application (handle 1).
    pub fn next_responder(&self, object: u64) -> u64 {
        let view = ViewId(object as u32);
        if object == misc::APP_HANDLE {
            return 0;
        }
        if self.windows.contains_key(&WindowId(object as u32)) {
            return misc::APP_HANDLE;
        }
        if let Some(controller) = self.controllers.get(&ControllerId(object as u32)) {
            if let Some(parent) = self.controller_ext(controller.id).parent {
                return parent.0 as u64;
            }
            if let Some(view) = controller.view {
                if let Some(window) = self.window_of(view) {
                    return window.0 as u64;
                }
            }
            return misc::APP_HANDLE;
        }
        if self.views.contains_key(&view) {
            if let Some(controller) = self.controllers.iter().find(|(_, c)| c.view == Some(view)).map(|(id, _)| *id) {
                return controller.0 as u64;
            }
            if let Some(superview) = self.views.get(&view).and_then(|v| v.superview) {
                return superview.0 as u64;
            }
            return misc::APP_HANDLE;
        }
        0
    }

    /// Whether an object can become first responder by
    /// default: text inputs and text views can.
    pub fn can_become_first_responder(&self, object: u64) -> bool {
        let view = ViewId(object as u32);
        self.text_fields.contains_key(&view) || self.text_views.contains_key(&view)
    }

    /// Make an object first responder, resigning the current
    /// one. Returns whether it became first responder.
    pub fn become_first_responder_object(&mut self, object: u64) -> bool {
        let view = ViewId(object as u32);
        if self.text_fields.contains_key(&view) {
            return self.become_first_responder(view).unwrap_or(false);
        }
        if self.text_views.contains_key(&view) {
            self.resign_current_first_responder();
            self.first_responder = Some(view);
            if let Some(text_view) = self.text_views.get_mut(&view) {
                text_view.begin_editing();
            }
            self.wave2.queue(Wave2Event::TextViewDidBegin { view });
            self.show_keyboard(CGRect::new(0.0, 544.0, 390.0, 300.0));
            return true;
        }
        if self.controllers.contains_key(&ControllerId(object as u32)) {
            self.resign_current_first_responder();
            self.wave2.first_responder_controller = Some(ControllerId(object as u32));
            return true;
        }
        if self.wave2.responder_objects.contains_key(&object) {
            self.resign_current_first_responder();
            if let Some(state) = self.wave2.responder_objects.get_mut(&object) {
                state.is_first_responder = true;
            }
            return true;
        }
        false
    }

    /// Resign first responder status for an object.
    pub fn resign_first_responder_object(&mut self, object: u64) -> bool {
        let view = ViewId(object as u32);
        if self.text_fields.contains_key(&view) {
            return self.resign_first_responder(view).unwrap_or(false);
        }
        if self.text_views.contains_key(&view) {
            if self.first_responder != Some(view) {
                return false;
            }
            self.first_responder = None;
            if let Some(text_view) = self.text_views.get_mut(&view) {
                text_view.end_editing();
            }
            self.wave2.queue(Wave2Event::TextViewDidEnd { view });
            self.hide_keyboard();
            return true;
        }
        if self.wave2.first_responder_controller == Some(ControllerId(object as u32)) {
            self.wave2.first_responder_controller = None;
            return true;
        }
        if let Some(state) = self.wave2.responder_objects.get_mut(&object) {
            if state.is_first_responder {
                state.is_first_responder = false;
                return true;
            }
        }
        false
    }

    pub fn is_first_responder_object(&self, object: u64) -> bool {
        let view = ViewId(object as u32);
        if self.first_responder == Some(view) {
            return true;
        }
        if self.wave2.first_responder_controller == Some(ControllerId(object as u32)) {
            return true;
        }
        self.wave2
            .responder_objects
            .get(&object)
            .map(|s| s.is_first_responder)
            .unwrap_or(false)
    }

    fn resign_current_first_responder(&mut self) {
        if let Some(view) = self.first_responder {
            let _ = self.resign_first_responder_object(view.0 as u64);
        }
        self.wave2.first_responder_controller = None;
        let responders: Vec<u64> = self.wave2.responder_objects.keys().copied().collect();
        for responder in responders {
            if let Some(state) = self.wave2.responder_objects.get_mut(&responder) {
                state.is_first_responder = false;
            }
        }
    }

    fn responder_input(&self, object: u64, accessory: bool) -> ObjRef {
        let view = ViewId(object as u32);
        if let Some(ext) = self.wave2.text_field_ext.get(&view) {
            return if accessory { ext.input_accessory_view } else { ext.input_view };
        }
        if let Some(ext) = self.wave2.text_view_ext.get(&view) {
            return if accessory { ext.input_accessory_view } else { ext.input_view };
        }
        let ext = self.view_ext(view);
        if accessory {
            ext.input_accessory_view
        } else {
            ext.input_view
        }
    }

    /// Resign the first responder if it is inside `view`.
    pub fn end_editing_in(&mut self, view: ViewId) -> bool {
        let Some(first) = self.first_responder else {
            return false;
        };
        let mut current = Some(first);
        for _ in 0..256 {
            let Some(id) = current else { break };
            if id == view {
                return self.resign_first_responder_object(first.0 as u64);
            }
            current = self.views.get(&id).and_then(|v| v.superview);
        }
        false
    }

    /// Find the responder that handles an action, walking
    /// the chain from `object`.
    pub fn target_for_action(&self, object: u64, _action: &str) -> u64 {
        let mut current = object;
        for _ in 0..256 {
            if current == 0 {
                return 0;
            }
            let next = self.next_responder(current);
            if next == 0 || next == current {
                return current;
            }
            current = next;
        }
        current
    }

    pub fn can_perform_action(&self, _object: u64, action: &str) -> bool {
        matches!(
            action,
            "copy:" | "cut:" | "paste:" | "select:" | "selectAll:" | "delete:"
        ) && self.first_responder.is_some()
    }

    /// UIAccessibility dispatch for views, controllers, and
    /// standalone responders.
    pub fn accessibility_dispatch(
        &mut self,
        object: u64,
        selector: &str,
        args: &[DispatchArg],
    ) -> Option<Result<DispatchValue, UIKitError>> {
        let view = ViewId(object as u32);
        // Activation and scrolling act on the view itself.
        match selector {
            "accessibilityActivate" => {
                if self.buttons.contains_key(&view) || self.wave2.control_ext.contains_key(&view) {
                    self.fire_control_events(view, 1 << 6);
                    return Some(Ok(DispatchValue::Int(1)));
                }
                return Some(Ok(DispatchValue::Int(0)));
            }
            "accessibilityIncrement" | "accessibilityDecrement" => {
                let up = selector == "accessibilityIncrement";
                if let Some(se) = self.wave2.slider_ext.get_mut(&view) {
                    let step = (se.max - se.min) / 10.0;
                    se.value = if up {
                        (se.value + step).min(se.max)
                    } else {
                        (se.value - step).max(se.min)
                    };
                    let value = se.value;
                    if let Some(lib) = self.sliders.get_mut(&view) {
                        lib.value = value;
                    }
                    self.fire_control_events(view, 1 << 12);
                } else if let Some(se) = self.wave2.stepper_ext.get_mut(&view) {
                    se.value = if up {
                        (se.value + se.step).min(se.max)
                    } else {
                        (se.value - se.step).max(se.min)
                    };
                    let value = se.value;
                    if let Some(lib) = self.steppers.get_mut(&view) {
                        lib.value = value;
                    }
                    self.fire_control_events(view, 1 << 12);
                }
                return Some(Ok(DispatchValue::Void));
            }
            "accessibilityScroll:" => {
                let direction = arg::int_at(args, 0, selector).unwrap_or(0);
                let Some(scroll) = self.scroll_views.get(&view).cloned() else {
                    return Some(Ok(DispatchValue::Int(0)));
                };
                let bounds = self.views.get(&view).map(|v| v.bounds()).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
                let mut offset = scroll.content_offset;
                match direction {
                    1 => offset.y = (offset.y - bounds.height()).max(0.0),
                    2 => offset.y += bounds.height(),
                    3 => offset.x = (offset.x - bounds.width()).max(0.0),
                    4 => offset.x += bounds.width(),
                    _ => {}
                }
                if offset == scroll.content_offset {
                    return Some(Ok(DispatchValue::Int(0)));
                }
                if let Some(scroll) = self.scroll_views.get_mut(&view) {
                    scroll.set_content_offset(offset, bounds.size);
                }
                self.wave2.pending_events.push(Wave2Event::ScrollDidScroll { view });
                return Some(Ok(DispatchValue::Int(1)));
            }
            "accessibilityPerformEscape" | "accessibilityPerformMagicTap" => {
                return Some(Ok(DispatchValue::Int(0)));
            }
            "accessibilityElementDidBecomeFocused" | "accessibilityElementDidLoseFocus" => {
                return Some(Ok(DispatchValue::Void));
            }
            _ => {}
        }
        // Property storage: view ext, controller view ext, or
        // standalone responder state.
        let frame = if self.views.contains_key(&view) {
            let frames = HashMap::new();
            self.frame_in_window(view, &frames)
        } else {
            CGRect::new(0.0, 0.0, 0.0, 0.0)
        };
        let container = self
            .views
            .get(&view)
            .and_then(|v| v.superview)
            .map(|s| s.0 as u64)
            .unwrap_or(0);
        if self.views.contains_key(&view) {
            let props = &mut self.view_ext_mut(view).a11y;
            return accessibility_props_dispatch(props, selector, args, frame, container);
        }
        let controller = ControllerId(object as u32);
        if self.controllers.contains_key(&controller) {
            if let Some(cview) = self.controllers.get(&controller).and_then(|c| c.view) {
                let frames = HashMap::new();
                let frame = self.frame_in_window(cview, &frames);
                let container = self
                    .views
                    .get(&cview)
                    .and_then(|v| v.superview)
                    .map(|s| s.0 as u64)
                    .unwrap_or(0);
                let props = &mut self.view_ext_mut(cview).a11y;
                return accessibility_props_dispatch(props, selector, args, frame, container);
            }
        }
        let state = self
            .wave2
            .responder_objects
            .entry(object)
            .or_insert_with(ResponderState::default);
        accessibility_props_dispatch(&mut state.a11y, selector, args, frame, container)
    }

    /// Fire control events on a view: record one fired
    /// action per target whose event mask intersects.
    pub fn fire_control_events(&mut self, view: ViewId, events: u64) {
        let targets = self
            .wave2
            .control_ext
            .get(&view)
            .map(|ext| ext.targets.clone())
            .unwrap_or_default();
        for target in targets {
            let matched = target.events & events;
            if matched != 0 {
                // One delivery per matched event bit, like
                // UIKit.
                let mut bits = matched;
                while bits != 0 {
                    let bit = bits & bits.wrapping_neg();
                    self.fired_actions.push(FiredAction {
                        button: view,
                        target: target.target,
                        action: target.action.clone(),
                        events: bit,
                    });
                    bits &= bits - 1;
                }
            }
        }
    }
}

/// UIAccessibility property get/set against shared storage.
/// `frame`/`container` are the live values for views (the
/// stored frame wins once set explicitly).
pub fn accessibility_props_dispatch(
    props: &mut AccessibilityProps,
    selector: &str,
    args: &[DispatchArg],
    frame: CGRect,
    container: u64,
) -> Option<Result<DispatchValue, UIKitError>> {
    fn text_or_nil(text: &str) -> DispatchValue {
        if text.is_empty() {
            DispatchValue::Object(0)
        } else {
            DispatchValue::Text(text.to_string())
        }
    }
    fn text_arg(args: &[DispatchArg]) -> String {
        match args.first() {
            Some(DispatchArg::Text(t)) => t.clone(),
            _ => String::new(),
        }
    }
    fn bool_arg(args: &[DispatchArg]) -> bool {
        match args.first() {
            Some(DispatchArg::Bool(b)) => *b,
            Some(DispatchArg::Int(n)) => *n != 0,
            _ => false,
        }
    }
    fn int_arg(args: &[DispatchArg]) -> i64 {
        match args.first() {
            Some(DispatchArg::Int(n)) => *n,
            Some(DispatchArg::Number(n)) => *n as i64,
            _ => 0,
        }
    }
    fn objects_arg(args: &[DispatchArg]) -> Vec<u64> {
        match args.first() {
            Some(DispatchArg::Objects(o)) => o.clone(),
            Some(DispatchArg::Object(o)) if *o != 0 => vec![*o],
            _ => Vec::new(),
        }
    }
    fn attributed_arg(args: &[DispatchArg]) -> Option<Vec<AttrRun>> {
        match args.first() {
            Some(DispatchArg::Attributed(runs)) => Some(runs.clone()),
            Some(DispatchArg::Text(t)) => Some(vec![AttrRun {
                text: t.clone(),
                font: None,
                color: None,
            }]),
            _ => None,
        }
    }
    let result = match selector {
        "accessibilityLabel" => text_or_nil(&props.label),
        "setAccessibilityLabel:" => {
            props.label = text_arg(args);
            DispatchValue::Void
        }
        "accessibilityValue" => text_or_nil(&props.value),
        "setAccessibilityValue:" => {
            props.value = text_arg(args);
            DispatchValue::Void
        }
        "accessibilityHint" => text_or_nil(&props.hint),
        "setAccessibilityHint:" => {
            props.hint = text_arg(args);
            DispatchValue::Void
        }
        "accessibilityIdentifier" => text_or_nil(&props.identifier),
        "setAccessibilityIdentifier:" => {
            props.identifier = text_arg(args);
            DispatchValue::Void
        }
        "accessibilityLanguage" => text_or_nil(&props.language),
        "setAccessibilityLanguage:" => {
            props.language = text_arg(args);
            DispatchValue::Void
        }
        "accessibilityTextualContext" => text_or_nil(&props.textual_context),
        "setAccessibilityTextualContext:" => {
            props.textual_context = text_arg(args);
            DispatchValue::Void
        }
        "isAccessibilityElement" => DispatchValue::Int(u64::from(props.is_element)),
        "setIsAccessibilityElement:" => {
            props.is_element = bool_arg(args);
            DispatchValue::Void
        }
        "accessibilityTraits" => DispatchValue::Int(props.traits),
        "setAccessibilityTraits:" => {
            props.traits = int_arg(args) as u64;
            DispatchValue::Void
        }
        "accessibilityElementsHidden" => DispatchValue::Int(u64::from(props.elements_hidden)),
        "setAccessibilityElementsHidden:" => {
            props.elements_hidden = bool_arg(args);
            DispatchValue::Void
        }
        "accessibilityViewIsModal" => DispatchValue::Int(u64::from(props.view_is_modal)),
        "setAccessibilityViewIsModal:" => {
            props.view_is_modal = bool_arg(args);
            DispatchValue::Void
        }
        "shouldGroupAccessibilityChildren" => DispatchValue::Int(u64::from(props.group_children)),
        "setShouldGroupAccessibilityChildren:" => {
            props.group_children = bool_arg(args);
            DispatchValue::Void
        }
        "accessibilityCustomActions" => DispatchValue::Objects(props.custom_actions.clone()),
        "setAccessibilityCustomActions:" => {
            props.custom_actions = objects_arg(args);
            DispatchValue::Void
        }
        "accessibilityCustomRotors" => DispatchValue::Objects(props.custom_rotors.clone()),
        "setAccessibilityCustomRotors:" => {
            props.custom_rotors = objects_arg(args);
            DispatchValue::Void
        }
        "accessibilityIgnoresInvertColors" => {
            DispatchValue::Int(u64::from(props.ignores_invert_colors))
        }
        "setAccessibilityIgnoresInvertColors:" => {
            props.ignores_invert_colors = bool_arg(args);
            DispatchValue::Void
        }
        "accessibilityRespondsToUserInteraction" => {
            DispatchValue::Int(u64::from(props.responds_to_user_interaction))
        }
        "accessibilityContainer" => {
            DispatchValue::Object(if props.container != 0 { props.container } else { container })
        }
        "setAccessibilityContainer:" => {
            props.container = match args.first() {
                Some(DispatchArg::Object(o)) => *o,
                _ => 0,
            };
            DispatchValue::Void
        }
        "accessibilityFrame" => DispatchValue::Rect(if props.frame.width() > 0.0 {
            props.frame
        } else {
            frame
        }),
        "setAccessibilityFrame:" => {
            if let Some(DispatchArg::Rect(r)) = args.first() {
                props.frame = *r;
            }
            DispatchValue::Void
        }
        "accessibilityActivationPoint" => DispatchValue::Point(coregraphics::CGPoint::new(
            props.activation_point.0,
            props.activation_point.1,
        )),
        "setAccessibilityActivationPoint:" => {
            if let Some(DispatchArg::Point(p)) = args.first() {
                props.activation_point = (p.x, p.y);
            }
            DispatchValue::Void
        }
        "accessibilityPath" => DispatchValue::Object(props.path),
        "setAccessibilityPath:" => {
            props.path = match args.first() {
                Some(DispatchArg::Object(o)) => *o,
                _ => 0,
            };
            DispatchValue::Void
        }
        "accessibilityUserInputLabels" => DispatchValue::Texts(props.user_input_labels.clone()),
        "setAccessibilityUserInputLabels:" => {
            props.user_input_labels = match args.first() {
                Some(DispatchArg::Texts(t)) => t.clone(),
                Some(DispatchArg::Text(t)) => vec![t.clone()],
                _ => Vec::new(),
            };
            DispatchValue::Void
        }
        "accessibilityAttributedLabel" => match &props.attributed_label {
            Some(runs) => DispatchValue::Attributed(runs.clone()),
            None => text_or_nil(&props.label),
        },
        "setAccessibilityAttributedLabel:" => {
            props.attributed_label = attributed_arg(args);
            DispatchValue::Void
        }
        "accessibilityAttributedValue" => match &props.attributed_value {
            Some(runs) => DispatchValue::Attributed(runs.clone()),
            None => text_or_nil(&props.value),
        },
        "setAccessibilityAttributedValue:" => {
            props.attributed_value = attributed_arg(args);
            DispatchValue::Void
        }
        "accessibilityAttributedHint" => match &props.attributed_hint {
            Some(runs) => DispatchValue::Attributed(runs.clone()),
            None => text_or_nil(&props.hint),
        },
        "setAccessibilityAttributedHint:" => {
            props.attributed_hint = attributed_arg(args);
            DispatchValue::Void
        }
        "accessibilityNavigationStyle" => DispatchValue::Int(props.navigation_style as u64),
        "setAccessibilityNavigationStyle:" => {
            props.navigation_style = int_arg(args);
            DispatchValue::Void
        }
        "accessibilityDirectTouchOptions" => DispatchValue::Int(props.direct_touch_options),
        "setAccessibilityDirectTouchOptions:" => {
            props.direct_touch_options = int_arg(args) as u64;
            DispatchValue::Void
        }
        "accessibilityCustomContent" => DispatchValue::Objects(props.custom_content.clone()),
        "setAccessibilityCustomContent:" => {
            props.custom_content = objects_arg(args);
            DispatchValue::Void
        }
        "accessibilityElements" => DispatchValue::Objects(props.elements.clone()),
        "setAccessibilityElements:" => {
            props.elements = objects_arg(args);
            DispatchValue::Void
        }
        "accessibilityHeaderElements" => DispatchValue::Objects(props.header_elements.clone()),
        "setAccessibilityHeaderElements:" => {
            props.header_elements = objects_arg(args);
            DispatchValue::Void
        }
        "accessibilityElementCount" => DispatchValue::Int(props.elements.len() as u64),
        "accessibilityElementAtIndex:" => {
            let index = int_arg(args).max(0) as usize;
            DispatchValue::Object(props.elements.get(index).copied().unwrap_or(0))
        }
        "indexOfAccessibilityElement:" => {
            let target = match args.first() {
                Some(DispatchArg::Object(o)) => *o,
                _ => 0,
            };
            let index = props
                .elements
                .iter()
                .position(|e| *e == target)
                .map(|i| i as i64)
                .unwrap_or(-1);
            DispatchValue::Int(index as u64)
        }
        _ => return None,
    };
    Some(Ok(result))
}

/// The point size of an image state.
pub fn image_point_size(state: &ImageState) -> CGSize {
    let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
    CGSize::new(
        state.image.width as f32 / scale,
        state.image.height as f32 / scale,
    )
}
/// Argument helpers shared by the Wave 2 handlers.
pub(crate) mod arg {
    use crate::{DispatchArg, UIKitError};

    pub fn err(selector: &str) -> UIKitError {
        UIKitError::UnsupportedDispatch {
            selector: selector.to_string(),
        }
    }

    pub fn bool_at(args: &[DispatchArg], index: usize, selector: &str) -> Result<bool, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Bool(b)) => Ok(*b),
            Some(DispatchArg::Int(n)) => Ok(*n != 0),
            _ => Err(err(selector)),
        }
    }

    pub fn int_at(args: &[DispatchArg], index: usize, selector: &str) -> Result<i64, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Int(n)) => Ok(*n),
            Some(DispatchArg::Number(n)) => Ok(*n as i64),
            Some(DispatchArg::Bool(b)) => Ok(*b as i64),
            _ => Err(err(selector)),
        }
    }

    pub fn number_at(args: &[DispatchArg], index: usize, selector: &str) -> Result<f64, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Number(n)) => Ok(*n),
            Some(DispatchArg::Int(n)) => Ok(*n as f64),
            _ => Err(err(selector)),
        }
    }

    pub fn text_at(args: &[DispatchArg], index: usize, selector: &str) -> Result<String, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Text(t)) => Ok(t.clone()),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(String::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn object_at(args: &[DispatchArg], index: usize, selector: &str) -> Result<u64, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Object(h)) => Ok(*h),
            Some(DispatchArg::Guest(a)) => Ok(*a),
            Some(DispatchArg::Int(n)) => Ok(*n as u64),
            _ => Err(err(selector)),
        }
    }

    pub fn ref_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<super::ObjRef, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Object(h)) => Ok(super::ObjRef::handle(*h)),
            Some(DispatchArg::Guest(a)) => Ok(super::ObjRef::guest(*a)),
            Some(DispatchArg::Int(n)) => Ok(super::ObjRef::handle(*n as u64)),
            _ => Err(err(selector)),
        }
    }

    pub fn rect_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<coregraphics::CGRect, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Rect(r)) => Ok(*r),
            _ => Err(err(selector)),
        }
    }

    pub fn point_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<coregraphics::CGPoint, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Point(p)) => Ok(*p),
            _ => Err(err(selector)),
        }
    }

    pub fn size_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<coregraphics::CGSize, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Size(s)) => Ok(*s),
            _ => Err(err(selector)),
        }
    }

    pub fn insets_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<(f32, f32, f32, f32), UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Insets(t, l, b, r)) => Ok((*t, *l, *b, *r)),
            _ => Err(err(selector)),
        }
    }

    pub fn objects_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<Vec<u64>, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Objects(list)) => Ok(list.clone()),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(Vec::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn texts_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<Vec<String>, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Texts(list)) => Ok(list.clone()),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(Vec::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn index_path_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<(i64, i64), UIKitError> {
        match args.get(index) {
            Some(DispatchArg::IndexPath(section, row)) => Ok((*section, *row)),
            _ => Err(err(selector)),
        }
    }

    pub fn data_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<Vec<u8>, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Data(bytes)) => Ok(bytes.clone()),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(Vec::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn attributed_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<Vec<crate::AttrRun>, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Attributed(runs)) => Ok(runs.clone()),
            Some(DispatchArg::Text(t)) => Ok(vec![crate::AttrRun {
                text: t.clone(),
                font: None,
                color: None,
            }]),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(Vec::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn attrs_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<Vec<(String, crate::AttrValue)>, UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Attrs(attrs)) => Ok(attrs.clone()),
            Some(DispatchArg::Object(0)) | Some(DispatchArg::Guest(0)) => Ok(Vec::new()),
            _ => Err(err(selector)),
        }
    }

    pub fn transform_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<[f64; 6], UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Transform(t)) => Ok(*t),
            _ => Err(err(selector)),
        }
    }

    pub fn range_at(
        args: &[DispatchArg],
        index: usize,
        selector: &str,
    ) -> Result<(u64, u64), UIKitError> {
        match args.get(index) {
            Some(DispatchArg::Range(location, length)) => Ok((*location, *length)),
            _ => Err(err(selector)),
        }
    }
}

impl UIKitRuntime {
    /// Wave 2 allocation for classes the pre-Wave-2
    /// `alloc_object` match does not cover.
    /// The registered class a host handle belongs to, for
    /// bridge object identity. None when the handle is not a
    /// host object.
    pub fn handle_class(&self, handle: u64) -> Option<String> {
        if handle == 0 {
            return None;
        }
        match handle {
            misc::APP_HANDLE => return Some("UIApplication".to_string()),
            misc::DEVICE_HANDLE => return Some("UIDevice".to_string()),
            MAIN_SCREEN_HANDLE => return Some("UIScreen".to_string()),
            misc::GENERAL_PASTEBOARD_HANDLE => return Some("UIPasteboard".to_string()),
            _ => {}
        }
        let id32 = handle as u32;
        if handle <= u32::MAX as u64 {
            if let Some(view) = self.views.get(&ViewId(id32)) {
                return Some(view.class_name.clone());
            }
            if let Some(controller) = self.controllers.get(&ControllerId(id32)) {
                return Some(controller.class_name.clone());
            }
            if self.windows.contains_key(&WindowId(id32)) {
                return Some("UIWindow".to_string());
            }
            if self.nav_controllers.contains_key(&NavigationControllerId(id32)) {
                return Some("UINavigationController".to_string());
            }
            if self.tab_controllers.contains_key(&TabBarControllerId(id32)) {
                return Some("UITabBarController".to_string());
            }
            if self.split_controllers.contains_key(&SplitViewControllerId(id32)) {
                return Some("UISplitViewController".to_string());
            }
            if self.page_controllers.contains_key(&PageViewControllerId(id32)) {
                return Some("UIPageViewController".to_string());
            }
            if self.alerts.contains_key(&AlertId(id32)) {
                return Some("UIAlertController".to_string());
            }
            if self.activities.contains_key(&ActivityId(id32)) {
                return Some("UIActivityViewController".to_string());
            }
            if self.search_controllers.contains_key(&SearchControllerId(id32)) {
                return Some("UISearchController".to_string());
            }
            if self.document_pickers.contains_key(&DocumentPickerId(id32)) {
                return Some("UIDocumentPickerViewController".to_string());
            }
            if self.popovers.contains_key(&PopoverId(id32)) {
                return Some("UIPopoverPresentationController".to_string());
            }
            if self.document_interactions.contains_key(&DocumentInteractionId(id32)) {
                return Some("UIDocumentInteractionController".to_string());
            }
            if self.print_interactions.contains_key(&PrintInteractionId(id32)) {
                return Some("UIPrintInteractionController".to_string());
            }
            if self.cloud_sharing.contains_key(&CloudSharingId(id32)) {
                return Some("UICloudSharingController".to_string());
            }
            if self.reference_libraries.contains_key(&ReferenceLibraryId(id32)) {
                return Some("UIReferenceLibraryViewController".to_string());
            }
            if self.document_browsers.contains_key(&DocumentBrowserId(id32)) {
                return Some("UIDocumentBrowserViewController".to_string());
            }
            if self.refresh_controls.contains_key(&RefreshControlId(id32)) {
                return Some("UIRefreshControl".to_string());
            }
        }
        if self.colors.contains_key(&handle) {
            return Some("UIColor".to_string());
        }
        if self.fonts.contains_key(&handle) {
            return Some("UIFont".to_string());
        }
        if self.wave2.images.contains_key(&handle) {
            return Some("UIImage".to_string());
        }
        if let Some(proxy) = self.wave2.appearance_proxies.get(&handle) {
            return Some(proxy.class_name.clone());
        }
        if let Some(class) = self.wave2.aux_class.get(&handle) {
            return Some(class.clone());
        }
        let w = &self.wave2;
        let named: Option<&str> = if w.nav_items.contains_key(&handle) {
            Some("UINavigationItem")
        } else if self.bar_button_items.contains_key(&handle) {
            Some("UIBarButtonItem")
        } else if self.tab_bar_items.contains_key(&handle) {
            Some("UITabBarItem")
        } else if w.appearances.contains_key(&handle) {
            Some(match w.appearances[&handle].kind {
                1 => "UINavigationBarAppearance",
                2 => "UITabBarAppearance",
                3 => "UIToolbarAppearance",
                4 => "UIBarButtonItemAppearance",
                5 => "UIBarButtonItemStateAppearance",
                6 => "UITabBarItemAppearance",
                7 => "UITabBarItemStateAppearance",
                _ => "UIBarAppearance",
            })
        } else if w.constraints.contains_key(&handle) {
            Some("NSLayoutConstraint")
        } else if w.anchors.contains_key(&handle) {
            Some("NSLayoutAnchor")
        } else if w.guides.contains_key(&handle) {
            Some("UILayoutGuide")
        } else if w.index_paths.contains_key(&handle) {
            Some("NSIndexPath")
        } else if w.text_ranges.contains_key(&handle) {
            Some("UITextRange")
        } else if w.text_positions.contains_key(&handle) {
            Some("UITextPosition")
        } else if w.button_configs.contains_key(&handle) {
            Some("UIButtonConfiguration")
        } else if w.sheets.contains_key(&handle) {
            Some("UISheetPresentationController")
        } else if w.detents.contains_key(&handle) {
            Some("UISheetPresentationControllerDetent")
        } else if w.layouts.contains_key(&handle) {
            Some(match w.layouts[&handle].kind {
                LayoutKind::Flow => "UICollectionViewFlowLayout",
                _ => "UICollectionViewLayout",
            })
        } else if w.layout_attrs.contains_key(&handle) {
            Some("UICollectionViewLayoutAttributes")
        } else if w.invalidation_contexts.contains_key(&handle) {
            Some("UICollectionViewLayoutInvalidationContext")
        } else if w.trait_objects.contains_key(&handle) {
            Some("UITraitCollection")
        } else if w.pasteboards.contains_key(&handle) {
            Some("UIPasteboard")
        } else if w.paths.contains_key(&handle) {
            Some("UIBezierPath")
        } else if w.touches.contains_key(&handle) {
            Some(if w.touches[&handle].touch_type == 3 { "UIPress" } else { "UITouch" })
        } else if w.events.contains_key(&handle) {
            Some("UIEvent")
        } else if w.print_infos.contains_key(&handle) {
            Some("UIPrintInfo")
        } else if w.print_formatters.contains_key(&handle) {
            Some(match w.print_formatters[&handle].kind {
                1 => "UIMarkupTextPrintFormatter",
                2 => "UIViewPrintFormatter",
                _ => "UISimpleTextPrintFormatter",
            })
        } else if w.shortcut_items.contains_key(&handle) {
            Some("UIApplicationShortcutItem")
        } else if w.renderers.contains_key(&handle) {
            Some(if w.renderers[&handle].kind == 1 {
                "UIGraphicsPDFRenderer"
            } else {
                "UIGraphicsImageRenderer"
            })
        } else if w.accessibility_elements.contains_key(&handle) {
            Some("UIAccessibilityElement")
        } else if w.accessibility_actions.contains_key(&handle) {
            Some("UIAccessibilityCustomAction")
        } else if w.activity_objects.contains_key(&handle) {
            Some("UIActivity")
        } else if w.effects.contains_key(&handle) {
            Some(match w.effects[&handle].kind {
                1 => "UIVibrancyEffect",
                2 => "UIGlassEffect",
                _ => "UIBlurEffect",
            })
        } else if w.animators.contains_key(&handle) {
            Some("UIViewPropertyAnimator")
        } else if w.scenes.contains_key(&handle) {
            Some("UIWindowScene")
        } else if w.coordinate_spaces.contains_key(&handle) {
            Some("UICoordinateSpace")
        } else if w.descriptors.contains_key(&handle) {
            Some("UIFontDescriptor")
        } else if w.symbol_configs.contains_key(&handle) {
            Some("UIImageSymbolConfiguration")
        } else if w.menu_elements.contains_key(&handle) {
            Some(match w.menu_elements[&handle].kind {
                0 => "UIAction",
                2 => "UIDeferredMenuElement",
                3 => "UICommand",
                4 => "UIKeyCommand",
                5 => "UIContextMenuConfiguration",
                _ => "UIMenu",
            })
        } else if w.alert_actions.contains_key(&handle) {
            Some("UIAlertAction")
        } else if w.layout_objects.contains_key(&handle) {
            Some(match &w.layout_objects[&handle] {
                LayoutObjectState::Dimension { .. } => "NSCollectionLayoutDimension",
                LayoutObjectState::Size { .. } => "NSCollectionLayoutSize",
                LayoutObjectState::Item { .. } => "NSCollectionLayoutItem",
                LayoutObjectState::Group { .. } => "NSCollectionLayoutGroup",
                LayoutObjectState::Section { .. } => "NSCollectionLayoutSection",
                LayoutObjectState::Supplementary { .. } => {
                    "NSCollectionLayoutSupplementaryItem"
                }
                LayoutObjectState::Anchor { .. } => "NSCollectionLayoutAnchor",
                LayoutObjectState::Spacing { .. } => "NSCollectionLayoutSpacing",
                LayoutObjectState::EdgeSpacing { .. } => "NSCollectionLayoutEdgeSpacing",
                LayoutObjectState::Attributes { .. } => {
                    "UICollectionViewLayoutAttributes"
                }
            })
        } else if w.textkit.storages.contains_key(&handle) {
            Some("NSTextStorage")
        } else if w.textkit.layout_managers.contains_key(&handle) {
            Some("NSLayoutManager")
        } else if w.textkit.containers.contains_key(&handle) {
            Some("NSTextContainer")
        } else if w.textkit.content_storages.contains_key(&handle) {
            Some("NSTextContentStorage")
        } else if w.textkit.layout_managers2.contains_key(&handle) {
            Some("NSTextLayoutManager")
        } else if w.textkit.elements.contains_key(&handle) {
            Some("NSTextParagraph")
        } else if w.textkit.ranges.contains_key(&handle) {
            Some("NSTextRange")
        } else if w.textkit.locations.contains_key(&handle) {
            Some("NSTextLocation")
        } else if w.textkit.attachments.contains_key(&handle) {
            Some("NSTextAttachment")
        } else if w.textkit.shadows.contains_key(&handle) {
            Some("NSShadow")
        } else if w.textkit.lists.contains_key(&handle) {
            Some("NSTextList")
        } else if w.textkit.table_blocks.contains_key(&handle) {
            Some("NSTextTableBlock")
        } else if w.textkit.blocks.contains_key(&handle) {
            Some("NSTextBlock")
        } else if w.textkit.viewport_controllers.contains_key(&handle) {
            Some("NSTextViewportLayoutController")
        } else if w.textkit.paragraph_styles.contains_key(&handle) {
            Some("NSParagraphStyle")
        } else if w.responder_objects.contains_key(&handle) {
            Some("UIResponder")
        } else if w.motion_effects.contains_key(&handle) {
            Some("UIMotionEffect")
        } else if w.feedback.contains_key(&handle) {
            Some("UIFeedbackGenerator")
        } else {
            None
        };
        named.map(|name| name.to_string())
    }

    /// The color a color handle resolves to under the current
    /// traits (dynamic colors pick their dark variant).
    pub fn resolved_color(&self, handle: u64) -> Option<CGColor> {
        let base = self.colors.get(&handle).copied()?;
        let dark_style = self
            .wave2
            .trait_objects
            .get(&self.wave2.current_traits)
            .map(|traits| traits.style == 2)
            .unwrap_or(false);
        if dark_style {
            if let Some(dark) = self
                .wave2
                .color_ext
                .get(&handle)
                .and_then(|ext| ext.dark)
            {
                return Some(dark);
            }
        }
        Some(base)
    }

    pub fn wave2_alloc(&mut self, class_name: &str) -> Result<u64, UIKitError> {
        // Singletons keep their canonical handles.
        match class_name {
            "UIApplication" => return Ok(misc::APP_HANDLE),
            "UIDevice" => return Ok(misc::DEVICE_HANDLE),
            "UIScreen" => return Ok(MAIN_SCREEN_HANDLE),
            _ => {}
        }
        // Windows.
        if self.class_inherits(class_name, "UIWindow") {
            return Ok(self.create_window().0 as u64);
        }
        // Controllers get a controller entry and a backing
        // view; containers add their chrome.
        if self.class_inherits(class_name, "UIViewController") {
            let id = ControllerId(self.alloc_id());
            // The backing view is a plain UIView; labeling it
            // with the controller class makes bridge receivers
            // resolve as controllers, so view messages
            // (setFrame:, addSubview:) miss the UIView chain.
            let view = self.alloc_view("UIView")?;
            self.controllers.insert(
                id,
                UIViewController {
                    id,
                    class_name: class_name.to_string(),
                    view: Some(view),
                    lifecycle: Vec::new(),
                    loaded: false,
                    memory_warnings: 0,
                },
            );
            containers::setup_controller(self, id, class_name);
            return Ok(id.0 as u64);
        }
        // Views get a view entry plus specialized state.
        if self.class_inherits(class_name, "UIView") {
            let id = self.alloc_view(class_name)?;
            self.setup_view_state(id, class_name);
            return Ok(id.0 as u64);
        }
        // Everything else is an aux object with per-class
        // state.
        let handle = self.alloc_aux(class_name);
        self.setup_aux_state(handle, class_name);
        Ok(handle)
    }

    /// Whether `class_name` is or inherits from `ancestor`
    /// in the UIKit registry.
    pub fn class_inherits(&self, class_name: &str, ancestor: &str) -> bool {
        let mut current = Some(class_name.to_string());
        for _ in 0..64 {
            let Some(name) = current else { return false };
            if name == ancestor {
                return true;
            }
            current = self
                .objc
                .class_id(&name)
                .and_then(|id| self.objc.class(id))
                .and_then(|class| class.superclass.clone());
        }
        false
    }

    /// The UIKit-registry superclass chain of a class,
    /// starting at the class itself.
    pub fn class_chain(&self, class_name: &str) -> Vec<String> {
        let mut chain = Vec::new();
        let mut current = Some(class_name.to_string());
        for _ in 0..64 {
            let Some(name) = current else { break };
            chain.push(name.clone());
            current = self
                .objc
                .class_id(&name)
                .and_then(|id| self.objc.class(id))
                .and_then(|class| class.superclass.clone());
        }
        chain
    }

    /// Specialized state for a freshly allocated view.
    pub fn setup_view_state(&mut self, view: ViewId, class_name: &str) {
        text::setup_view_state(self, view, class_name);
        controls::setup_view_state(self, view, class_name);
        containers::setup_view_state(self, view, class_name);
        misc::setup_view_state(self, view, class_name);
    }

    /// State for a freshly allocated aux object.
    pub fn setup_aux_state(&mut self, handle: u64, class_name: &str) {
        text::setup_aux_state(self, handle, class_name);
        controls::setup_aux_state(self, handle, class_name);
        containers::setup_aux_state(self, handle, class_name);
        misc::setup_aux_state(self, handle, class_name);
    }

    /// Wave 2 class-method dispatch.
    pub fn wave2_dispatch_class(
        &mut self,
        class_name: &str,
        selector: &str,
        args: &[DispatchArg],
    ) -> Result<DispatchValue, UIKitError> {
        self.wave2_try_dispatch_class(class_name, selector, args)
            .unwrap_or_else(|| {
                Err(UIKitError::UnsupportedDispatch {
                    selector: selector.to_string(),
                })
            })
    }

    /// Wave 2 class-method dispatch as an Option.
    pub fn wave2_try_dispatch_class(
        &mut self,
        class_name: &str,
        selector: &str,
        args: &[DispatchArg],
    ) -> Option<Result<DispatchValue, UIKitError>> {
        if let Some(result) = text::dispatch_class(self, class_name, selector, args) {
            return Some(result);
        }
        if let Some(result) = controls::dispatch_class(self, class_name, selector, args) {
            return Some(result);
        }
        if let Some(result) = containers::dispatch_class(self, class_name, selector, args) {
            return Some(result);
        }
        if let Some(result) = misc::dispatch_class(self, class_name, selector, args) {
            return Some(result);
        }
        None
    }

    /// Wave 2 instance-method dispatch: core view/controller
    /// handling first, then the domain modules.
    pub fn wave2_dispatch_value(
        &mut self,
        class_name: &str,
        selector: &str,
        object: u64,
        args: &[DispatchArg],
    ) -> Result<DispatchValue, UIKitError> {
        self.wave2_try_dispatch_value(class_name, selector, object, args)
            .unwrap_or_else(|| {
                Err(UIKitError::UnsupportedDispatch {
                    selector: selector.to_string(),
                })
            })
    }

    /// Wave 2 dispatch as an Option: None means no Wave 2
    /// module handles the selector for this object.
    pub fn wave2_try_dispatch_value(
        &mut self,
        class_name: &str,
        selector: &str,
        object: u64,
        args: &[DispatchArg],
    ) -> Option<Result<DispatchValue, UIKitError>> {
        if let Some(result) = self.dispatch_core_value(class_name, selector, object, args) {
            return Some(result);
        }
        if let Some(result) = text::dispatch_value(self, class_name, selector, object, args) {
            return Some(result);
        }
        if let Some(result) = controls::dispatch_value(self, class_name, selector, object, args) {
            return Some(result);
        }
        if let Some(result) = containers::dispatch_value(self, class_name, selector, object, args) {
            return Some(result);
        }
        if let Some(result) = misc::dispatch_value(self, class_name, selector, object, args) {
            return Some(result);
        }
        None
    }
}
