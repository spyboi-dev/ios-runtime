//! SwiftUI-compatible declarative view tree, rendered into the
//! existing UIKit view hierarchy.
//!
//! A view is a `ViewNode` tree. `State` holds a value and notifies
//! listeners when it changes; `Binding` is a get/set pair over a
//! state; `ObservedObject` wraps a value and publishes a change
//! event when it is mutated. The runtime renders a tree into real
//! `UIKitRuntime` views: `Text` becomes a `UILabel`, `Button` a
//! `UIButton`, `VStack`/`HStack` a `UIStackView`, `List` a
//! `UITableView`, `NavigationView` a `UINavigationController`.
//! Re-rendering rebuilds the UIKit tree from the current body, so a
//! state change shows up after `update`.

pub mod layout;
pub mod parity;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;

pub use round4::{
    diff_views5, env_diff5, flatten_views5, layout_stack5, merge_transactions5,
    negotiate_axis5, property_change5, sample_transaction5, EnvChain5, EnvChange5, FlatView5,
    LayoutChild5, NegotiatedAxis5, PropChange5, StateReport5, StateStore5, ViewDiff5,
    ViewDiffError5, ViewSpec5, ViewUpdate5,
};

use combine::{AnyPublisher, PassthroughSubject, Published};
use coregraphics::{CGColor, CGPoint, CGRect, CGSize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use uikit::{
    ControllerId, NavigationControllerId, StackAxis, TabBarControllerId, UIDatePickerMode,
    UIKitRuntime, ViewId,
};

#[derive(Debug)]
pub enum SwiftUIError {
    UnknownView(u32),
    UnknownController(u32),
    UnknownNavigationController(u32),
    NoAction(u32),
    UIKit(uikit::UIKitError),
}

impl fmt::Display for SwiftUIError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownView(id) => write!(f, "unknown view {id}"),
            Self::UnknownController(id) => write!(f, "unknown view controller {id}"),
            Self::UnknownNavigationController(id) => {
                write!(f, "unknown navigation controller {id}")
            }
            Self::NoAction(id) => write!(f, "view {id} has no action"),
            Self::UIKit(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SwiftUIError {}

impl From<uikit::UIKitError> for SwiftUIError {
    fn from(e: uikit::UIKitError) -> Self {
        Self::UIKit(e)
    }
}

/// Cross-axis alignment of a stack's children. For a
/// `VStack` this is the horizontal alignment (`Leading` is
/// the leading edge); for an `HStack` it is the vertical
/// alignment (`Leading` is the top). SwiftUI's default is
/// `.center` for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackAlignment {
    Leading,
    Center,
    Trailing,
}

/// Where a view sits inside its `.frame` box. SwiftUI's
/// default is `.center`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameAlignment {
    TopLeading,
    Top,
    TopTrailing,
    Leading,
    Center,
    Trailing,
    BottomLeading,
    Bottom,
    BottomTrailing,
}

/// A view modifier: one transform applied to a rendered view.
/// Layout modifiers (`Frame`, `Offset`, `Position`) move or
/// resize the real view; effect modifiers are recorded per view
/// in `applied_modifiers`, and the ones the UIKit view models
/// (`Opacity`, `CornerRadius`, `Border`) also change the view.
#[derive(Debug, Clone, PartialEq)]
pub enum Modifier {
    Padding(f32),
    Background(CGColor),
    ForegroundColor(CGColor),
    Font(f32),
    /// `.frame(width:height:alignment:)`: fix the view size
    /// and align the content inside the box.
    Frame {
        width: Option<f32>,
        height: Option<f32>,
        alignment: FrameAlignment,
    },
    /// `.offset(x:y:)`: shift the view origin.
    Offset { x: f32, y: f32 },
    /// `.position(x:y:)`: place the view origin.
    Position { x: f32, y: f32 },
    /// `.rotationEffect`: rotate the view by `degrees`.
    RotationEffect(f32),
    /// `.scaleEffect`: scale the view by `scale`.
    ScaleEffect(f32),
    /// `.opacity`: the view alpha, clamped to `[0, 1]`.
    Opacity(f32),
    /// `.blur(radius:)`: blur radius in points.
    Blur(f32),
    /// `.shadow`: color, radius, and offset.
    Shadow {
        color: CGColor,
        radius: f32,
        x: f32,
        y: f32,
    },
    /// `.brightness`: `-1` darkens to black, `1` to white.
    Brightness(f32),
    /// `.contrast`: `0` is gray, `1` is unchanged.
    Contrast(f32),
    /// `.saturation`: `0` is grayscale, `1` is unchanged.
    Saturation(f32),
    /// `.hueRotation`: hue shift in degrees.
    HueRotation(f32),
    /// `.grayscale`: `0` is full color, `1` is gray.
    Grayscale(f32),
    /// `.colorMultiply`: multiply the view color by this color.
    ColorMultiply(CGColor),
    /// `.blendMode`: how the view blends with what is behind it.
    BlendMode(coregraphics::CGBlendMode),
    /// `.mask`: the shape that clips the view, by name.
    Mask(String),
    /// `.transition`: how the view appears and disappears.
    Transition(TransitionKind),
    /// `.animation`: the animation applied with this modifier.
    Animation(AnimationKind),
    /// `.border`: a border of `color` and `width`.
    Border { color: CGColor, width: f32 },
    /// `.cornerRadius`: the corner radius in points.
    CornerRadius(f32),
    /// `.clipped`: clip the view to its bounds.
    Clipped(bool),
    /// `.clipShape`: the shape that clips the view, by name.
    ClipShape(String),
    /// `.contentShape`: the shape used for hit testing, by name.
    ContentShape(String),
    /// `.disabled`: the view ignores input when true.
    Disabled(bool),
    /// `.allowsHitTesting`: the view takes hits when true.
    AllowsHitTesting(bool),
    /// `.overlay`: a color drawn over the view.
    Overlay(CGColor),
    /// `.fontWeight`: the weight of the text, by name
    /// (`"bold"`, `"semibold"`, `"light"`, ...).
    FontWeight(String),
    /// `.lineLimit`: at most this many lines of text, or
    /// unlimited when `None`.
    LineLimit(Option<usize>),
    /// `.multilineTextAlignment`: how wrapped lines align
    /// (`"leading"`, `"center"`, `"trailing"`).
    MultilineTextAlignment(String),
    /// `.foregroundStyle`: the style drawn in front of the view,
    /// by name (`"primary"`, `"secondary"`, `"tint"`, ...).
    ForegroundStyle(String),
    /// `.tint`: the accent color of the view's controls.
    Tint(CGColor),
    /// `.ignoresSafeArea`: the view extends under the safe area
    /// when true.
    IgnoresSafeArea(bool),
    /// `.scrollDisabled`: the view's scroll view does not scroll
    /// when true.
    ScrollDisabled(bool),
    /// `.textSelection`: text in the view is selectable when true.
    TextSelection(bool),
    /// `.kerning`: extra space between characters, in points.
    Kerning(f32),
    /// `.bold`: bold text when true.
    Bold(bool),
    /// `.italic`: italic text when true.
    Italic(bool),
    /// `.underline`: underlined text when true.
    Underline(bool),
    /// `.strikethrough`: struck-through text when true.
    Strikethrough(bool),
}

/// A `.transition` kind: how a view appears and disappears.
#[derive(Debug, Clone, PartialEq)]
pub enum TransitionKind {
    Opacity,
    Scale,
    Slide,
    /// `.move(edge:)`: slide in from this edge.
    Move(String),
    /// `.asymmetric(insertion:removal:)`: different transitions
    /// for appearing and disappearing.
    Asymmetric {
        insertion: Box<TransitionKind>,
        removal: Box<TransitionKind>,
    },
}

/// An `.animation` kind: the animation a modifier applies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationKind {
    Default,
    Linear(f32),
    EaseIn(f32),
    EaseOut(f32),
    EaseInOut(f32),
    Spring { response: f32, damping: f32 },
}

impl AnimationKind {
    /// The duration in seconds, or `0.35` for the default and
    /// spring animations, which carry no duration.
    pub fn duration(&self) -> f32 {
        match self {
            Self::Default => 0.35,
            Self::Linear(d) | Self::EaseIn(d) | Self::EaseOut(d) | Self::EaseInOut(d) => *d,
            Self::Spring { response, .. } => *response,
        }
    }
}

/// One mark in a Swift Charts chart: a bar or a line point at
/// `label` with numeric `value`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartMark {
    pub kind: ChartMarkKind,
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartMarkKind {
    Bar,
    Line,
}

impl ChartMark {
    pub fn bar(label: &str, value: f64) -> Self {
        Self {
            kind: ChartMarkKind::Bar,
            label: label.to_string(),
            value,
        }
    }

    pub fn line(label: &str, value: f64) -> Self {
        Self {
            kind: ChartMarkKind::Line,
            label: label.to_string(),
            value,
        }
    }
}

/// A MapKit region: a center coordinate and a span in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapRegion {
    pub center_lat: f64,
    pub center_lon: f64,
    pub lat_delta: f64,
    pub lon_delta: f64,
}

impl MapRegion {
    pub fn new(center_lat: f64, center_lon: f64, lat_delta: f64, lon_delta: f64) -> Self {
        Self {
            center_lat,
            center_lon,
            lat_delta,
            lon_delta,
        }
    }

    /// True when the coordinate falls inside the region.
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        (lat - self.center_lat).abs() <= self.lat_delta / 2.0
            && (lon - self.center_lon).abs() <= self.lon_delta / 2.0
    }
}

/// One map annotation: a pin with a title at a coordinate.
#[derive(Debug, Clone, PartialEq)]
pub struct MapAnnotation {
    pub title: String,
    pub lat: f64,
    pub lon: f64,
}

impl MapAnnotation {
    pub fn new(title: &str, lat: f64, lon: f64) -> Self {
        Self {
            title: title.to_string(),
            lat,
            lon,
        }
    }
}

/// A declarative view node. `Button` carries its action; `Modified`
/// wraps a child with one modifier.
pub enum ViewNode {
    Text {
        text: String,
        font_size: f32,
    },
    Image {
        name: String,
        width: f32,
        height: f32,
        /// True for `Image(systemName:)`: a symbol image. A
        /// symbol presents a text edge for default stack
        /// spacing; a plain image does not.
        system: bool,
    },
    Button {
        title: String,
        action: Rc<dyn Fn()>,
    },
    VStack {
        /// `None` is SwiftUI's default: the gap is picked per
        /// neighbor pair (see `stack_gaps`). `Some` is an
        /// explicit spacing, the uniform gap for every pair
        /// that takes one.
        spacing: Option<f32>,
        alignment: StackAlignment,
        children: Vec<ViewNode>,
    },
    HStack {
        /// `None` is SwiftUI's default (see `stack_gaps`);
        /// `Some` is an explicit spacing.
        spacing: Option<f32>,
        alignment: StackAlignment,
        children: Vec<ViewNode>,
    },
    ZStack {
        children: Vec<ViewNode>,
    },
    List {
        rows: Vec<String>,
    },
    NavigationView {
        root: Box<ViewNode>,
        title: String,
    },
    NavigationLink {
        title: String,
        destination: Box<ViewNode>,
    },
    /// `NavigationStack`: the iOS 16 navigation container. The
    /// root renders into a `UINavigationController`; pushes and
    /// pops go through `SwiftUIRuntime::push_stack` /
    /// `pop_stack`, which record the path.
    NavigationStack {
        root: Box<ViewNode>,
        title: String,
    },
    /// `.sheet`: content rendered into its own controller and
    /// marked presented until `dismiss_sheet` runs.
    Sheet {
        content: Box<ViewNode>,
    },
    /// `TabView`: one tab per controller, selected through the
    /// `UITabBarController` it renders into.
    TabView {
        tabs: Vec<(String, ViewNode)>,
    },
    /// `ScrollView`: content inside a `UIScrollView` with the
    /// given content size.
    ScrollView {
        content: Box<ViewNode>,
        content_size: CGSize,
    },
    /// `LazyVGrid`: items laid out by a flow layout through a
    /// `UICollectionView`; `columns` is the target column count
    /// at the screen width.
    LazyVGrid {
        columns: usize,
        items: Vec<String>,
        item_size: CGSize,
    },
    /// An environment value set for the subtree: rendering stores
    /// `value` under `key` in the runtime's environment.
    Environment {
        key: String,
        value: String,
        child: Box<ViewNode>,
    },
    /// `GeometryReader`: the child renders in a frame of the
    /// offered size, and the runtime records the size it was
    /// offered so the test can read it back.
    GeometryReader {
        size: CGSize,
        child: Box<ViewNode>,
    },
    /// A preference value: rendering stores `value` under `key`
    /// in the runtime's preferences, so it bubbles up out of the
    /// subtree instead of down into it.
    PreferenceKey {
        key: String,
        value: String,
        child: Box<ViewNode>,
    },
    /// `matchedGeometryEffect`: rendering records the view under
    /// (`id`, `namespace`); two views with the same pair are a
    /// source and a destination for the same geometry animation.
    MatchedGeometryEffect {
        id: String,
        namespace: String,
        child: Box<ViewNode>,
    },
    /// A text field, optionally tied to a `@FocusState` key: when
    /// the runtime's focused field matches `focus_key`, the field
    /// becomes first responder while rendering.
    TextField {
        placeholder: String,
        text: String,
        focus_key: Option<String>,
    },
    /// A toolbar: the child renders, and the items are recorded
    /// on the runtime as the navigation bar items.
    Toolbar {
        items: Vec<String>,
        child: Box<ViewNode>,
    },
    /// A confirmation dialog: the child renders, and the dialog
    /// is recorded on the runtime until `choose_dialog_button`
    /// picks one of its buttons.
    ConfirmationDialog {
        title: String,
        buttons: Vec<String>,
        child: Box<ViewNode>,
    },
    /// `.searchable`: the child renders, and the query is
    /// recorded as the runtime's current search query.
    Searchable {
        query: String,
        child: Box<ViewNode>,
    },
    /// `.refreshable`: the child renders, and pulling to refresh
    /// runs `action` through `SwiftUIRuntime::refresh`.
    Refreshable {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// A Swift Charts chart: one mark per data point. Rendering
    /// draws the chart into a plain view and records the marks,
    /// so the test can read back the count and the values.
    Chart {
        marks: Vec<ChartMark>,
    },
    /// A MapKit map: a region, annotations, and an optional user
    /// location dot. Rendering draws the map into a plain view
    /// and records the region and annotations.
    Map {
        region: MapRegion,
        annotations: Vec<MapAnnotation>,
        shows_user_location: bool,
    },
    /// A `PhotosPicker`: a button that records the currently
    /// selected photo identifiers. `select_photos` changes the
    /// selection the way a user picking in the sheet would.
    PhotosPicker {
        title: String,
        selection: Vec<String>,
    },
    /// A `ShareLink`: a button that records the item to share and
    /// its preview.
    ShareLink {
        item: String,
        preview: String,
    },
    /// `contentUnavailableView`: a placeholder shown when there
    /// is nothing to show. Rendering records the title and
    /// description and draws a label with the title.
    ContentUnavailable {
        title: String,
        description: String,
    },
    /// `.scrollPosition`: the child renders inside a scroll view
    /// at the recorded offset. `set_scroll_position` moves it
    /// the way a user scrolling would.
    ScrollPosition {
        position: f32,
        child: Box<ViewNode>,
    },
    /// `.onChange`: the child renders, and the action runs when
    /// `trigger_change` is called for the view.
    OnChange {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.task`: the child renders, and the action runs when the
    /// view appears, which here is render time.
    Task {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.onAppear`: the child renders, and the action runs when
    /// the view appears, which here is render time.
    /// `appear_count` counts the runs.
    OnAppear {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.onDisappear`: the child renders, and the action runs
    /// when `trigger_disappear` is called for the view.
    OnDisappear {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.onReceive`: the child renders, and the action runs when
    /// `send_receive` is called for the view, the way a
    /// publisher emitting would trigger it.
    OnReceive {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.environmentObject`: the child renders with the object
    /// recorded under `key` in the runtime's environment
    /// objects, so the subtree can read it back.
    EnvironmentObject {
        key: String,
        value: String,
        child: Box<ViewNode>,
    },
    /// `.focused`: the child renders, and its focus binding is
    /// recorded under `focus_key`. The view counts as focused
    /// while the runtime's focused field matches the key.
    Focused {
        focus_key: String,
        child: Box<ViewNode>,
    },
    /// `.keyboardShortcut`: the child renders, and the shortcut
    /// is recorded; `press_shortcut` runs its action.
    KeyboardShortcut {
        key: String,
        modifiers: Vec<String>,
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.draggable`: the child renders, and `payload` is the
    /// drag item `start_drag` hands out.
    Draggable {
        payload: String,
        child: Box<ViewNode>,
    },
    /// `.dropDestination`: the child renders, and `drop` runs
    /// the action with the dropped payload when its type is in
    /// `accepted_types`.
    DropDestination {
        accepted_types: Vec<String>,
        child: Box<ViewNode>,
        action: Rc<dyn Fn(String)>,
    },
    /// `.fileImporter`: the child renders, and `import_file`
    /// runs the action with the picked path.
    FileImporter {
        allowed_types: Vec<String>,
        child: Box<ViewNode>,
        action: Rc<dyn Fn(String)>,
    },
    /// `.fileExporter`: the child renders, and `export_file`
    /// runs the action with the destination path.
    FileExporter {
        document: String,
        child: Box<ViewNode>,
        action: Rc<dyn Fn(String)>,
    },
    /// `.print`: the child renders, and the view is recorded as
    /// a print job in `print_jobs`.
    Print {
        child: Box<ViewNode>,
    },
    /// `.share`: the child renders, and `share` records the item
    /// as shared.
    Share {
        item: String,
        child: Box<ViewNode>,
    },
    /// `.openURL`: the child renders, and `open_url` records the
    /// URL as opened.
    OpenURL {
        url: String,
        child: Box<ViewNode>,
    },
    /// `.webAuthenticationSession`: the child renders, and
    /// `start_auth_session` returns a canned callback URL for
    /// `callback_scheme` and records the session.
    WebAuthenticationSession {
        url: String,
        callback_scheme: String,
        child: Box<ViewNode>,
    },
    /// `.fullScreenCover`: like `.sheet`, but the content takes
    /// the whole screen. Rendering presents it in its own
    /// controller until `dismiss_full_screen_cover` runs.
    FullScreenCover {
        content: Box<ViewNode>,
    },
    /// `.popover`: content anchored to the presenting view.
    /// Rendering presents it in its own controller until
    /// `dismiss_popover` runs.
    Popover {
        content: Box<ViewNode>,
    },
    /// A `Menu`: a button labelled `label` that offers `items`.
    /// Rendering records the items; `choose_menu_item` picks one.
    Menu {
        label: String,
        items: Vec<String>,
    },
    /// `.swipeActions`: actions offered on a swipe, on the
    /// leading or trailing edge. Rendering records them;
    /// `perform_swipe_action` runs one.
    SwipeActions {
        actions: Vec<String>,
        edge: SwipeEdge,
        child: Box<ViewNode>,
    },
    /// `.navigationTitle`: the child renders, and the title is
    /// recorded as the runtime's navigation title.
    NavigationTitle {
        title: String,
        child: Box<ViewNode>,
    },
    /// `.tabItem`: the child renders, and the label and optional
    /// system image are recorded as its tab item.
    TabItem {
        label: String,
        system_image: Option<String>,
        child: Box<ViewNode>,
    },
    /// `.badge`: the child renders, and the value is recorded as
    /// its badge.
    Badge {
        value: String,
        child: Box<ViewNode>,
    },
    /// `.hoverEffect`: the child's hover style. Rendering
    /// records the effect; `apply_hover` marks the view
    /// hovered, which is what `hover_count` counts. A pointer
    /// is not needed to record the effect: this is the same
    /// shape as `.focusable`, a declared capability plus a
    /// caller-driven event.
    HoverEffect {
        effect: HoverEffectKind,
        child: Box<ViewNode>,
    },
    /// `.focusable`: the child can take keyboard focus.
    /// Rendering records it; `set_focus` moves focus to it.
    Focusable {
        child: Box<ViewNode>,
    },
    /// `.accessibilityHidden`: the child is hidden from
    /// VoiceOver when `hidden` is true. Rendering records it
    /// in the accessibility map; the label stays in the tree.
    AccessibilityHidden {
        hidden: bool,
        child: Box<ViewNode>,
    },
    /// `.dynamicTypeSize`: the child renders at this text size.
    /// Rendering records it and sets the "sizeCategory"
    /// environment key, the same key `EnvironmentValues` reads.
    DynamicTypeSize {
        size: DynamicTypeSize,
        child: Box<ViewNode>,
    },
    /// `.preferredColorScheme`: the child renders in this
    /// scheme. Rendering records it and sets the "colorScheme"
    /// environment key.
    PreferredColorScheme {
        scheme: ColorScheme,
        child: Box<ViewNode>,
    },
    /// `.statusBarHidden`: the child renders with the status
    /// bar hidden when `hidden` is true. Rendering records the
    /// last value rendered.
    StatusBarHidden {
        hidden: bool,
        child: Box<ViewNode>,
    },
    /// `.navigationBarHidden`: the child renders with the
    /// navigation bar hidden when `hidden` is true. Rendering
    /// records the last value rendered.
    NavigationBarHidden {
        hidden: bool,
        child: Box<ViewNode>,
    },
    /// `.navigationBarBackButtonHidden`: the child renders
    /// without the navigation back button when `hidden` is
    /// true. Rendering records the last value rendered.
    NavigationBarBackButtonHidden {
        hidden: bool,
        child: Box<ViewNode>,
    },
    /// `.interactiveDismissDisabled`: a presented sheet or
    /// cover cannot be dismissed by dragging when `disabled`
    /// is true. Rendering records it per view.
    InteractiveDismissDisabled {
        disabled: bool,
        child: Box<ViewNode>,
    },
    /// `.presentationDetents`: the detents a sheet or cover
    /// offers. Rendering records them; `select_detent` picks
    /// one, only when it is listed.
    PresentationDetents {
        detents: Vec<PresentationDetent>,
        child: Box<ViewNode>,
    },
    /// `.presentationDragIndicator`: the sheet shows the drag
    /// indicator when `visible` is true. Rendering records it
    /// per view.
    PresentationDragIndicator {
        visible: bool,
        child: Box<ViewNode>,
    },
    /// `.presentationBackground`: the sheet's background
    /// colour. Rendering records it per view.
    PresentationBackground {
        color: CGColor,
        child: Box<ViewNode>,
    },
    /// `.presentationCornerRadius`: the sheet's corner radius.
    /// Rendering records it per view.
    PresentationCornerRadius {
        radius: f32,
        child: Box<ViewNode>,
    },
    /// `.onHover`: the child renders, and the action runs when
    /// `trigger_hover` is called with the pointer over or away
    /// from the view. A pointer is not needed to record it: the
    /// caller drives the event, the same shape as `.onAppear`.
    OnHover {
        child: Box<ViewNode>,
        action: Rc<dyn Fn(bool)>,
    },
    /// `.onTapGesture`: the child renders, and the action runs
    /// when `trigger_tap_gesture` is called for the view.
    OnTapGesture {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.onLongPressGesture`: the child renders, and the action
    /// runs when `trigger_long_press` is called for the view.
    /// `minimum_duration` is the press length in seconds the
    /// gesture requires.
    OnLongPressGesture {
        child: Box<ViewNode>,
        minimum_duration: f32,
        action: Rc<dyn Fn()>,
    },
    /// `.gesture`: the child renders with a gesture of `kind`,
    /// and the action runs when `trigger_gesture` is called.
    Gesture {
        kind: GestureKind,
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.simultaneousGesture`: like `.gesture`, but the gesture
    /// recognizes at the same time as the view's own gestures
    /// instead of competing with them. Rendering records it
    /// separately so both can fire.
    SimultaneousGesture {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `.highPriorityGesture`: like `.gesture`, but the gesture
    /// wins over the view's own gestures. Rendering records it
    /// separately so it fires first.
    HighPriorityGesture {
        child: Box<ViewNode>,
        action: Rc<dyn Fn()>,
    },
    /// `Form`: a grouped list of controls. Rendering stacks
    /// the children vertically with no spacing, the way a
    /// grouped table lays out rows.
    Form {
        children: Vec<ViewNode>,
    },
    /// `Group`: a transparent container. The children render
    /// in the same frame, with no view of their own.
    Group {
        children: Vec<ViewNode>,
    },
    /// `Section`: a headed block of rows. Rendering stacks the
    /// children and records the header and footer.
    Section {
        header: Option<String>,
        footer: Option<String>,
        children: Vec<ViewNode>,
    },
    /// `ForEach`: one child per item, built by `content`.
    /// Rendering stacks them vertically in item order.
    ForEach {
        items: Vec<String>,
        content: Rc<dyn Fn(&str) -> ViewNode>,
    },
    /// `Divider`: a one-point horizontal rule.
    Divider,
    /// `Toggle`: a labelled switch. Rendering creates a
    /// `UISwitch` and records the label.
    Toggle {
        label: String,
        is_on: bool,
    },
    /// `Slider`: a value between `minimum` and `maximum`.
    /// Rendering creates a `UISlider`.
    Slider {
        minimum: f32,
        maximum: f32,
        value: f32,
    },
    /// `Stepper`: a value that moves by `step` between
    /// `minimum` and `maximum`. Rendering creates a
    /// `UIStepper` that does not wrap.
    Stepper {
        minimum: f64,
        maximum: f64,
        step: f64,
        value: f64,
    },
    /// `Picker`: one row per component. Rendering creates a
    /// `UIPickerView` and selects `selected` per component.
    Picker {
        components: Vec<Vec<String>>,
        selected: Vec<usize>,
    },
    /// `DatePicker`: a date in `mode`. Rendering creates a
    /// `UIDatePicker` with no bounds.
    DatePicker {
        mode: UIDatePickerMode,
        date: i64,
    },
    /// `ColorPicker`: a colour well. Rendering draws a plain
    /// view and records the colour: there is no UIKit colour
    /// well in this runtime.
    ColorPicker {
        color: CGColor,
    },
    /// `SecureField`: a password field. Rendering creates a
    /// `UITextField` with the text set, and records the view
    /// as a secure field.
    SecureField {
        placeholder: String,
        text: String,
    },
    /// `TextEditor`: a multi-line editable field. Rendering
    /// creates an editable `UITextView`.
    TextEditor {
        text: String,
    },
    /// `ProgressView`: a progress bar, or a spinner when
    /// `progress` is `None`. Rendering creates a
    /// `UIProgressView` at the progress, or 0 for a spinner.
    ProgressView {
        progress: Option<f32>,
    },
    /// `Label`: a titled row with an optional system image.
    /// Rendering creates a label and records the image name.
    Label {
        title: String,
        system_image: Option<String>,
    },
    /// `Link`: a button that opens `url`. Rendering creates a
    /// button and records the URL; `open_link` records it as
    /// opened.
    Link {
        title: String,
        url: String,
    },
    /// `DisclosureGroup`: a labelled block that expands to show
    /// its children. Rendering shows the children only while
    /// `is_expanded`; `toggle_disclosure` flips it.
    DisclosureGroup {
        label: String,
        is_expanded: bool,
        children: Vec<ViewNode>,
    },
    /// `OutlineGroup`: a tree of labelled rows. Rendering
    /// flattens it into one table section, children indented
    /// under their parent.
    OutlineGroup {
        items: Vec<(String, Vec<String>)>,
    },
    /// `LazyVStack`: a vertical stack that records itself as
    /// lazy. Rendering lays it out like a `VStack`: the views
    /// are real, the laziness is the declaration.
    LazyVStack {
        /// `None` is SwiftUI's default (see `stack_gaps`);
        /// `Some` is an explicit spacing.
        spacing: Option<f32>,
        children: Vec<ViewNode>,
    },
    /// `LazyHStack`: a horizontal stack that records itself as
    /// lazy. Rendering lays it out like an `HStack`.
    LazyHStack {
        /// `None` is SwiftUI's default (see `stack_gaps`);
        /// `Some` is an explicit spacing.
        spacing: Option<f32>,
        children: Vec<ViewNode>,
    },
    /// `LazyHGrid`: items laid out in `rows` rows through a
    /// `UICollectionView`, the horizontal twin of `LazyVGrid`.
    LazyHGrid {
        rows: usize,
        items: Vec<String>,
        item_size: CGSize,
    },
    /// `ScrollViewReader`: the child renders, and `scroll_to`
    /// records a target view to scroll to.
    ScrollViewReader {
        child: Box<ViewNode>,
    },
    /// A shape view: a filled rectangle. Rendering creates a
    /// view and records the shape name.
    Rectangle,
    /// A shape view: a filled circle.
    Circle,
    /// A shape view: a filled ellipse.
    Ellipse,
    /// A shape view: a filled capsule.
    Capsule,
    /// A shape view: a rectangle with rounded corners. Rendering
    /// sets the layer corner radius to `radius`.
    RoundedRectangle {
        radius: f32,
    },
    /// `Gauge`: a meter showing `value` between `min` and `max`,
    /// labelled `label`. Rendering creates a gauge view and
    /// records the range and value.
    Gauge {
        label: String,
        value: f64,
        min: f64,
        max: f64,
    },
    /// `Grid`: rows of views laid out in a grid. Rendering
    /// places each cell in its row and column and records the
    /// grid size.
    Grid {
        rows: Vec<Vec<ViewNode>>,
    },
    /// `LabeledContent`: a label beside a value view. Rendering
    /// lays the label and the content out side by side.
    LabeledContent {
        label: String,
        content: Box<ViewNode>,
    },
    /// `ControlGroup`: controls grouped into one row. Rendering
    /// lays the children out horizontally.
    ControlGroup {
        children: Vec<ViewNode>,
    },
    /// `TimelineView`: a view that re-renders on a schedule.
    /// Rendering draws the child once and records the interval;
    /// `advance_timeline` counts the ticks that elapsed.
    TimelineView {
        interval_ms: u64,
        child: Box<ViewNode>,
    },
    /// `Canvas`: a drawing surface of the given size. Rendering
    /// creates the view and records the size.
    Canvas {
        width: f32,
        height: f32,
    },
    /// `AsyncImage`: an image loaded from `url`, showing
    /// `placeholder` until it arrives. Rendering creates the
    /// image view and records the URL; `complete_async_image`
    /// marks it loaded.
    AsyncImage {
        url: String,
        placeholder: String,
    },
    /// `EmptyView`: no view at all. Rendering creates a
    /// zero-size view.
    EmptyView,
    /// A solid color view. Rendering creates a view whose
    /// background is `color`.
    ColorView {
        color: CGColor,
    },
    /// `Alert`: a modal alert with a title, a message, and
    /// buttons. Rendering creates the alert controller and
    /// records it; `choose_alert_button` records the choice.
    Alert {
        title: String,
        message: String,
        buttons: Vec<String>,
    },
    /// `.contextMenu`: a long-press menu on the child. Rendering
    /// draws the child and records the menu items;
    /// `choose_context_menu_item` records the choice.
    ContextMenu {
        items: Vec<String>,
        child: Box<ViewNode>,
    },
    /// `@State` storage: the child renders, and `key`/`value`
    /// are recorded as the state's current value. `set_state`
    /// changes it; the change count is `state_change_count`.
    StateView {
        key: String,
        value: String,
        child: Box<ViewNode>,
    },
    Spacer,
    Modified {
        child: Box<ViewNode>,
        modifier: Modifier,
    },
}

/// The hover style `.hoverEffect` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverEffectKind {
    Automatic,
    Highlight,
    Lift,
}

/// The text sizes `.dynamicTypeSize` applies, from the
/// smallest to the largest accessibility size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynamicTypeSize {
    XSmall,
    Small,
    Medium,
    Large,
    XLarge,
    XXLarge,
    XXXLarge,
    Accessibility1,
    Accessibility2,
    Accessibility3,
    Accessibility4,
    Accessibility5,
}

impl DynamicTypeSize {
    /// The "sizeCategory" environment value this size sets.
    pub fn environment_value(&self) -> &'static str {
        match self {
            Self::XSmall => "xSmall",
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::XLarge => "xLarge",
            Self::XXLarge => "xxLarge",
            Self::XXXLarge => "xxxLarge",
            Self::Accessibility1 => "accessibilityMedium",
            Self::Accessibility2 => "accessibilityLarge",
            Self::Accessibility3 => "accessibilityExtraLarge",
            Self::Accessibility4 => "accessibilityExtraExtraLarge",
            Self::Accessibility5 => "accessibilityExtraExtraExtraLarge",
        }
    }
}

/// The scheme `.preferredColorScheme` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorScheme {
    Light,
    Dark,
}

impl ColorScheme {
    /// The "colorScheme" environment value this scheme sets.
    pub fn environment_value(&self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// One detent a sheet or cover offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PresentationDetent {
    Medium,
    Large,
    Fraction(f32),
    Height(f32),
}

/// Which edge `.swipeActions` attach to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeEdge {
    Leading,
    Trailing,
}

/// A gesture `.gesture` attaches to a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureKind {
    Tap,
    LongPress,
    Drag,
    Magnification,
    Rotation,
}

impl ViewNode {
    pub fn text(text: &str) -> Self {
        Self::Text {
            text: text.to_string(),
            font_size: 17.0,
        }
    }

    pub fn image(name: &str, width: f32, height: f32) -> Self {
        Self::Image {
            name: name.to_string(),
            width,
            height,
            system: false,
        }
    }

    /// `Image(systemName:)`: a symbol image, text-like for
    /// default stack spacing.
    pub fn system_image(name: &str, width: f32, height: f32) -> Self {
        Self::Image {
            name: name.to_string(),
            width,
            height,
            system: true,
        }
    }

    pub fn button<F: Fn() + 'static>(title: &str, action: F) -> Self {
        Self::Button {
            title: title.to_string(),
            action: Rc::new(action),
        }
    }

    /// A `VStack` with SwiftUI's default spacing: the gap is
    /// picked per neighbor pair (see `stack_gaps`).
    pub fn vstack(children: Vec<ViewNode>) -> Self {
        Self::VStack {
            spacing: None,
            alignment: StackAlignment::Center,
            children,
        }
    }

    pub fn vstack_aligned(
        spacing: f32,
        alignment: StackAlignment,
        children: Vec<ViewNode>,
    ) -> Self {
        Self::VStack {
            spacing: Some(spacing),
            alignment,
            children,
        }
    }

    /// A `VStack` with an explicit spacing, used for every
    /// pair.
    pub fn vstack_with_spacing(children: Vec<ViewNode>, spacing: f32) -> Self {
        Self::VStack {
            spacing: Some(spacing),
            alignment: StackAlignment::Center,
            children,
        }
    }

    /// An `HStack` with SwiftUI's default spacing (see
    /// `stack_gaps`).
    pub fn hstack(children: Vec<ViewNode>) -> Self {
        Self::HStack {
            spacing: None,
            alignment: StackAlignment::Center,
            children,
        }
    }

    pub fn hstack_aligned(
        spacing: f32,
        alignment: StackAlignment,
        children: Vec<ViewNode>,
    ) -> Self {
        Self::HStack {
            spacing: Some(spacing),
            alignment,
            children,
        }
    }

    /// An `HStack` with an explicit spacing, used for every
    /// pair.
    pub fn hstack_with_spacing(children: Vec<ViewNode>, spacing: f32) -> Self {
        Self::HStack {
            spacing: Some(spacing),
            alignment: StackAlignment::Center,
            children,
        }
    }

    pub fn zstack(children: Vec<ViewNode>) -> Self {
        Self::ZStack { children }
    }

    pub fn list(rows: Vec<String>) -> Self {
        Self::List { rows }
    }

    pub fn navigation_view(root: ViewNode, title: &str) -> Self {
        Self::NavigationView {
            root: Box::new(root),
            title: title.to_string(),
        }
    }

    pub fn navigation_link(destination: ViewNode, title: &str) -> Self {
        Self::NavigationLink {
            title: title.to_string(),
            destination: Box::new(destination),
        }
    }

    pub fn navigation_stack(root: ViewNode, title: &str) -> Self {
        Self::NavigationStack {
            root: Box::new(root),
            title: title.to_string(),
        }
    }

    pub fn sheet(content: ViewNode) -> Self {
        Self::Sheet {
            content: Box::new(content),
        }
    }

    pub fn full_screen_cover(content: ViewNode) -> Self {
        Self::FullScreenCover {
            content: Box::new(content),
        }
    }

    pub fn popover(content: ViewNode) -> Self {
        Self::Popover {
            content: Box::new(content),
        }
    }

    pub fn menu(label: &str, items: Vec<String>) -> Self {
        Self::Menu {
            label: label.to_string(),
            items,
        }
    }

    pub fn swipe_actions(actions: Vec<String>, edge: SwipeEdge, child: ViewNode) -> Self {
        Self::SwipeActions {
            actions,
            edge,
            child: Box::new(child),
        }
    }

    pub fn navigation_title(title: &str, child: ViewNode) -> Self {
        Self::NavigationTitle {
            title: title.to_string(),
            child: Box::new(child),
        }
    }

    pub fn tab_item(label: &str, system_image: Option<&str>, child: ViewNode) -> Self {
        Self::TabItem {
            label: label.to_string(),
            system_image: system_image.map(|s| s.to_string()),
            child: Box::new(child),
        }
    }

    pub fn badge(value: &str, child: ViewNode) -> Self {
        Self::Badge {
            value: value.to_string(),
            child: Box::new(child),
        }
    }

    pub fn hover_effect(effect: HoverEffectKind, child: ViewNode) -> Self {
        Self::HoverEffect {
            effect,
            child: Box::new(child),
        }
    }

    pub fn focusable(child: ViewNode) -> Self {
        Self::Focusable {
            child: Box::new(child),
        }
    }

    pub fn accessibility_hidden(hidden: bool, child: ViewNode) -> Self {
        Self::AccessibilityHidden {
            hidden,
            child: Box::new(child),
        }
    }

    pub fn dynamic_type_size(size: DynamicTypeSize, child: ViewNode) -> Self {
        Self::DynamicTypeSize {
            size,
            child: Box::new(child),
        }
    }

    pub fn preferred_color_scheme(scheme: ColorScheme, child: ViewNode) -> Self {
        Self::PreferredColorScheme {
            scheme,
            child: Box::new(child),
        }
    }

    pub fn status_bar_hidden(hidden: bool, child: ViewNode) -> Self {
        Self::StatusBarHidden {
            hidden,
            child: Box::new(child),
        }
    }

    pub fn navigation_bar_hidden(hidden: bool, child: ViewNode) -> Self {
        Self::NavigationBarHidden {
            hidden,
            child: Box::new(child),
        }
    }

    pub fn navigation_bar_back_button_hidden(hidden: bool, child: ViewNode) -> Self {
        Self::NavigationBarBackButtonHidden {
            hidden,
            child: Box::new(child),
        }
    }

    pub fn interactive_dismiss_disabled(disabled: bool, child: ViewNode) -> Self {
        Self::InteractiveDismissDisabled {
            disabled,
            child: Box::new(child),
        }
    }

    pub fn presentation_detents(detents: Vec<PresentationDetent>, child: ViewNode) -> Self {
        Self::PresentationDetents {
            detents,
            child: Box::new(child),
        }
    }

    pub fn presentation_drag_indicator(visible: bool, child: ViewNode) -> Self {
        Self::PresentationDragIndicator {
            visible,
            child: Box::new(child),
        }
    }

    pub fn presentation_background(color: CGColor, child: ViewNode) -> Self {
        Self::PresentationBackground {
            color,
            child: Box::new(child),
        }
    }

    pub fn presentation_corner_radius(radius: f32, child: ViewNode) -> Self {
        Self::PresentationCornerRadius {
            radius,
            child: Box::new(child),
        }
    }

    pub fn on_hover<F: Fn(bool) + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnHover {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn on_tap_gesture<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnTapGesture {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn on_long_press_gesture<F: Fn() + 'static>(
        child: ViewNode,
        minimum_duration: f32,
        action: F,
    ) -> Self {
        Self::OnLongPressGesture {
            child: Box::new(child),
            minimum_duration,
            action: Rc::new(action),
        }
    }

    pub fn gesture<F: Fn() + 'static>(kind: GestureKind, child: ViewNode, action: F) -> Self {
        Self::Gesture {
            kind,
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn simultaneous_gesture<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::SimultaneousGesture {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn high_priority_gesture<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::HighPriorityGesture {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    /// Apply `modifier` to `child`, the way `.modifier` chains
    /// in SwiftUI.
    pub fn modified(child: ViewNode, modifier: Modifier) -> Self {
        Self::Modified {
            child: Box::new(child),
            modifier,
        }
    }

    pub fn tab_view(tabs: Vec<(String, ViewNode)>) -> Self {
        Self::TabView { tabs }
    }

    pub fn scroll_view(content: ViewNode, content_width: f32, content_height: f32) -> Self {
        Self::ScrollView {
            content: Box::new(content),
            content_size: CGSize::new(content_width, content_height),
        }
    }

    pub fn lazy_vgrid(
        columns: usize,
        items: Vec<String>,
        item_width: f32,
        item_height: f32,
    ) -> Self {
        Self::LazyVGrid {
            columns,
            items,
            item_size: CGSize::new(item_width, item_height),
        }
    }

    pub fn environment(key: &str, value: &str, child: ViewNode) -> Self {
        Self::Environment {
            key: key.to_string(),
            value: value.to_string(),
            child: Box::new(child),
        }
    }

    pub fn geometry_reader(child: ViewNode, width: f32, height: f32) -> Self {
        Self::GeometryReader {
            size: CGSize::new(width, height),
            child: Box::new(child),
        }
    }

    pub fn preference(key: &str, value: &str, child: ViewNode) -> Self {
        Self::PreferenceKey {
            key: key.to_string(),
            value: value.to_string(),
            child: Box::new(child),
        }
    }

    pub fn matched_geometry(id: &str, namespace: &str, child: ViewNode) -> Self {
        Self::MatchedGeometryEffect {
            id: id.to_string(),
            namespace: namespace.to_string(),
            child: Box::new(child),
        }
    }

    pub fn text_field(placeholder: &str) -> Self {
        Self::TextField {
            placeholder: placeholder.to_string(),
            text: String::new(),
            focus_key: None,
        }
    }

    pub fn text_field_focused(placeholder: &str, focus_key: &str) -> Self {
        Self::TextField {
            placeholder: placeholder.to_string(),
            text: String::new(),
            focus_key: Some(focus_key.to_string()),
        }
    }

    pub fn toolbar(items: Vec<String>, child: ViewNode) -> Self {
        Self::Toolbar {
            items,
            child: Box::new(child),
        }
    }

    pub fn confirmation_dialog(title: &str, buttons: Vec<String>, child: ViewNode) -> Self {
        Self::ConfirmationDialog {
            title: title.to_string(),
            buttons,
            child: Box::new(child),
        }
    }

    pub fn searchable(query: &str, child: ViewNode) -> Self {
        Self::Searchable {
            query: query.to_string(),
            child: Box::new(child),
        }
    }

    pub fn refreshable<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::Refreshable {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn chart(marks: Vec<ChartMark>) -> Self {
        Self::Chart { marks }
    }

    pub fn map(
        region: MapRegion,
        annotations: Vec<MapAnnotation>,
        shows_user_location: bool,
    ) -> Self {
        Self::Map {
            region,
            annotations,
            shows_user_location,
        }
    }

    pub fn photos_picker(title: &str, selection: Vec<String>) -> Self {
        Self::PhotosPicker {
            title: title.to_string(),
            selection,
        }
    }

    pub fn share_link(item: &str, preview: &str) -> Self {
        Self::ShareLink {
            item: item.to_string(),
            preview: preview.to_string(),
        }
    }

    pub fn content_unavailable(title: &str, description: &str) -> Self {
        Self::ContentUnavailable {
            title: title.to_string(),
            description: description.to_string(),
        }
    }

    pub fn scroll_position(position: f32, child: ViewNode) -> Self {
        Self::ScrollPosition {
            position,
            child: Box::new(child),
        }
    }

    pub fn rectangle() -> Self {
        Self::Rectangle
    }

    pub fn circle() -> Self {
        Self::Circle
    }

    pub fn ellipse() -> Self {
        Self::Ellipse
    }

    pub fn capsule() -> Self {
        Self::Capsule
    }

    pub fn rounded_rectangle(radius: f32) -> Self {
        Self::RoundedRectangle { radius }
    }

    pub fn gauge(label: &str, value: f64, min: f64, max: f64) -> Self {
        Self::Gauge {
            label: label.to_string(),
            value,
            min,
            max,
        }
    }

    pub fn grid(rows: Vec<Vec<ViewNode>>) -> Self {
        Self::Grid { rows }
    }

    pub fn labeled_content(label: &str, content: ViewNode) -> Self {
        Self::LabeledContent {
            label: label.to_string(),
            content: Box::new(content),
        }
    }

    pub fn control_group(children: Vec<ViewNode>) -> Self {
        Self::ControlGroup { children }
    }

    pub fn timeline_view(interval_ms: u64, child: ViewNode) -> Self {
        Self::TimelineView {
            interval_ms,
            child: Box::new(child),
        }
    }

    pub fn canvas(width: f32, height: f32) -> Self {
        Self::Canvas { width, height }
    }

    pub fn async_image(url: &str, placeholder: &str) -> Self {
        Self::AsyncImage {
            url: url.to_string(),
            placeholder: placeholder.to_string(),
        }
    }

    pub fn empty_view() -> Self {
        Self::EmptyView
    }

    pub fn color_view(color: CGColor) -> Self {
        Self::ColorView { color }
    }

    pub fn alert(title: &str, message: &str, buttons: Vec<String>) -> Self {
        Self::Alert {
            title: title.to_string(),
            message: message.to_string(),
            buttons,
        }
    }

    pub fn context_menu(items: Vec<String>, child: ViewNode) -> Self {
        Self::ContextMenu {
            items,
            child: Box::new(child),
        }
    }

    pub fn state_view(key: &str, value: &str, child: ViewNode) -> Self {
        Self::StateView {
            key: key.to_string(),
            value: value.to_string(),
            child: Box::new(child),
        }
    }

    pub fn on_change<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnChange {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn task<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::Task {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn on_appear<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnAppear {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn on_disappear<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnDisappear {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn on_receive<F: Fn() + 'static>(child: ViewNode, action: F) -> Self {
        Self::OnReceive {
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn environment_object(key: &str, value: &str, child: ViewNode) -> Self {
        Self::EnvironmentObject {
            key: key.to_string(),
            value: value.to_string(),
            child: Box::new(child),
        }
    }

    pub fn focused(focus_key: &str, child: ViewNode) -> Self {
        Self::Focused {
            focus_key: focus_key.to_string(),
            child: Box::new(child),
        }
    }

    pub fn keyboard_shortcut<F: Fn() + 'static>(
        key: &str,
        modifiers: Vec<String>,
        child: ViewNode,
        action: F,
    ) -> Self {
        Self::KeyboardShortcut {
            key: key.to_string(),
            modifiers,
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn draggable(payload: &str, child: ViewNode) -> Self {
        Self::Draggable {
            payload: payload.to_string(),
            child: Box::new(child),
        }
    }

    pub fn drop_destination<F: Fn(String) + 'static>(
        accepted_types: Vec<String>,
        child: ViewNode,
        action: F,
    ) -> Self {
        Self::DropDestination {
            accepted_types,
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn file_importer<F: Fn(String) + 'static>(
        allowed_types: Vec<String>,
        child: ViewNode,
        action: F,
    ) -> Self {
        Self::FileImporter {
            allowed_types,
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn file_exporter<F: Fn(String) + 'static>(
        document: &str,
        child: ViewNode,
        action: F,
    ) -> Self {
        Self::FileExporter {
            document: document.to_string(),
            child: Box::new(child),
            action: Rc::new(action),
        }
    }

    pub fn print_view(child: ViewNode) -> Self {
        Self::Print {
            child: Box::new(child),
        }
    }

    pub fn share(item: &str, child: ViewNode) -> Self {
        Self::Share {
            item: item.to_string(),
            child: Box::new(child),
        }
    }

    pub fn open_url(url: &str, child: ViewNode) -> Self {
        Self::OpenURL {
            url: url.to_string(),
            child: Box::new(child),
        }
    }

    pub fn web_auth_session(url: &str, callback_scheme: &str, child: ViewNode) -> Self {
        Self::WebAuthenticationSession {
            url: url.to_string(),
            callback_scheme: callback_scheme.to_string(),
            child: Box::new(child),
        }
    }

    pub fn spacer() -> Self {
        Self::Spacer
    }

    pub fn form(children: Vec<ViewNode>) -> Self {
        Self::Form { children }
    }

    pub fn group(children: Vec<ViewNode>) -> Self {
        Self::Group { children }
    }

    pub fn section(header: Option<&str>, footer: Option<&str>, children: Vec<ViewNode>) -> Self {
        Self::Section {
            header: header.map(|s| s.to_string()),
            footer: footer.map(|s| s.to_string()),
            children,
        }
    }

    pub fn for_each<F: Fn(&str) -> ViewNode + 'static>(items: Vec<String>, content: F) -> Self {
        Self::ForEach {
            items,
            content: Rc::new(content),
        }
    }

    pub fn divider() -> Self {
        Self::Divider
    }

    pub fn toggle(label: &str, is_on: bool) -> Self {
        Self::Toggle {
            label: label.to_string(),
            is_on,
        }
    }

    pub fn slider(minimum: f32, maximum: f32, value: f32) -> Self {
        Self::Slider {
            minimum,
            maximum,
            value,
        }
    }

    pub fn stepper(minimum: f64, maximum: f64, step: f64, value: f64) -> Self {
        Self::Stepper {
            minimum,
            maximum,
            step,
            value,
        }
    }

    pub fn picker(components: Vec<Vec<String>>, selected: Vec<usize>) -> Self {
        Self::Picker {
            components,
            selected,
        }
    }

    pub fn date_picker(mode: UIDatePickerMode, date: i64) -> Self {
        Self::DatePicker { mode, date }
    }

    pub fn color_picker(color: CGColor) -> Self {
        Self::ColorPicker { color }
    }

    pub fn secure_field(placeholder: &str, text: &str) -> Self {
        Self::SecureField {
            placeholder: placeholder.to_string(),
            text: text.to_string(),
        }
    }

    pub fn text_editor(text: &str) -> Self {
        Self::TextEditor {
            text: text.to_string(),
        }
    }

    pub fn progress_view(progress: Option<f32>) -> Self {
        Self::ProgressView { progress }
    }

    pub fn label(title: &str, system_image: Option<&str>) -> Self {
        Self::Label {
            title: title.to_string(),
            system_image: system_image.map(|s| s.to_string()),
        }
    }

    pub fn link(title: &str, url: &str) -> Self {
        Self::Link {
            title: title.to_string(),
            url: url.to_string(),
        }
    }

    pub fn disclosure_group(label: &str, is_expanded: bool, children: Vec<ViewNode>) -> Self {
        Self::DisclosureGroup {
            label: label.to_string(),
            is_expanded,
            children,
        }
    }

    pub fn outline_group(items: Vec<(String, Vec<String>)>) -> Self {
        Self::OutlineGroup { items }
    }

    pub fn lazy_vstack(children: Vec<ViewNode>) -> Self {
        Self::LazyVStack {
            spacing: None,
            children,
        }
    }

    pub fn lazy_vstack_with_spacing(children: Vec<ViewNode>, spacing: f32) -> Self {
        Self::LazyVStack {
            spacing: Some(spacing),
            children,
        }
    }

    pub fn lazy_hstack(children: Vec<ViewNode>) -> Self {
        Self::LazyHStack {
            spacing: None,
            children,
        }
    }

    pub fn lazy_hstack_with_spacing(children: Vec<ViewNode>, spacing: f32) -> Self {
        Self::LazyHStack {
            spacing: Some(spacing),
            children,
        }
    }

    pub fn lazy_hgrid(rows: usize, items: Vec<String>, item_size: CGSize) -> Self {
        Self::LazyHGrid {
            rows,
            items,
            item_size,
        }
    }

    pub fn scroll_view_reader(child: ViewNode) -> Self {
        Self::ScrollViewReader {
            child: Box::new(child),
        }
    }

    pub fn padding(self, amount: f32) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::Padding(amount),
        }
    }

    pub fn frame(self, width: Option<f32>, height: Option<f32>) -> Self {
        self.frame_aligned(width, height, FrameAlignment::Center)
    }

    pub fn frame_aligned(
        self,
        width: Option<f32>,
        height: Option<f32>,
        alignment: FrameAlignment,
    ) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::Frame {
                width,
                height,
                alignment,
            },
        }
    }

    pub fn ignores_safe_area(self) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::IgnoresSafeArea(true),
        }
    }

    pub fn background(self, color: CGColor) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::Background(color),
        }
    }

    pub fn foreground_color(self, color: CGColor) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::ForegroundColor(color),
        }
    }

    pub fn border(self, color: CGColor, width: f32) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::Border { color, width },
        }
    }

    pub fn font(self, size: f32) -> Self {
        Self::Modified {
            child: Box::new(self),
            modifier: Modifier::Font(size),
        }
    }
}

/// SwiftUI's default stack gap where the per-neighbor rule
/// does not make neighbors touch.
pub const DEFAULT_STACK_SPACING: f32 = 8.0;

/// What a view presents at one edge, for stack spacing.
/// SwiftUI picks a `VStack`'s default gap per neighbor pair:
/// text-like neighbors touch (0), every other pair is
/// `DEFAULT_STACK_SPACING`, and no gap sits beside a
/// `Spacer`. An explicit spacing and every `HStack` pair
/// keep one uniform gap. Sheets, alerts and empty views
/// take no gap at all. Measured against macOS SwiftUI
/// (SwiftOpenUI spacing fixtures, MIT; semantics only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackSpacingEdge {
    /// A text-like edge: two of these facing each other in
    /// a default `VStack` touch.
    Text,
    /// A `Spacer` edge: no default `VStack` gap beside it.
    Spacer,
    /// An edge that takes no gap: a sheet, an alert, an
    /// empty view, or a stack/group with nothing at that
    /// edge.
    NoGap,
    /// Anything else: the pair gaps by the uniform spacing.
    Other,
}

/// Which end of a view along a stack axis an edge query asks
/// about: the start edge faces the previous neighbor, the end
/// edge faces the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StackEdgeSide {
    Start,
    End,
}

/// Classify the edge `node` presents on `side` along `axis`.
///
/// A text edge is: a `Text`; a symbol image
/// (`Image(systemName:)`); a stack whose child at that edge
/// is text (a cross-axis stack — a row in a column — needs
/// every child text at that edge); and a text edge seen
/// through `.frame`, `.background`, `.border`,
/// `.foregroundColor`, `.font`, or a state host
/// (`StateView`). A `Group` is transparent: its edge child
/// decides. A `Spacer` presents `Spacer`; a sheet, an
/// alert and an empty view present `NoGap`. `.padding`, a
/// real `ZStack` and everything else are `Other`. (This
/// tree's `.background` carries a color, so there is no
/// synthetic background zstack to mark; a background view
/// node, if one is added, must keep its content's edge the
/// way the color modifier does, while a real `ZStack`
/// stays `Other`.)
pub fn stack_spacing_edge(
    node: &ViewNode,
    axis: StackAxis,
    side: StackEdgeSide,
) -> StackSpacingEdge {
    match node {
        ViewNode::Text { .. } => StackSpacingEdge::Text,
        ViewNode::Image { system, .. } => {
            if *system {
                StackSpacingEdge::Text
            } else {
                StackSpacingEdge::Other
            }
        }
        ViewNode::Spacer => StackSpacingEdge::Spacer,
        ViewNode::Sheet { .. } | ViewNode::Alert { .. } | ViewNode::EmptyView => {
            StackSpacingEdge::NoGap
        }
        ViewNode::VStack { children, .. } | ViewNode::LazyVStack { children, .. } => {
            stack_children_edge(children, StackAxis::Vertical, axis, side)
        }
        ViewNode::HStack { children, .. } | ViewNode::LazyHStack { children, .. } => {
            stack_children_edge(children, StackAxis::Horizontal, axis, side)
        }
        // A group has no axis of its own; it presents its
        // edge child's edge along the queried axis.
        ViewNode::Group { children } => stack_children_edge(children, axis, axis, side),
        ViewNode::StateView { child, .. } => stack_spacing_edge(child, axis, side),
        ViewNode::Modified { child, modifier } => match modifier {
            Modifier::Frame { .. }
            | Modifier::Background(_)
            | Modifier::Border { .. }
            | Modifier::ForegroundColor(_)
            | Modifier::Font(_) => stack_spacing_edge(child, axis, side),
            _ => StackSpacingEdge::Other,
        },
        _ => StackSpacingEdge::Other,
    }
}

/// The edge a stack presents: along its own axis, the child
/// at that edge decides, skipping children that take no gap
/// (an empty view at the edge does not hide the text behind
/// it); across its axis (a row in a column, a column in a
/// row), every gap-taking child must present text at that
/// edge. A stack with nothing gap-taking at the edge
/// presents `NoGap`.
fn stack_children_edge(
    children: &[ViewNode],
    stack_axis: StackAxis,
    axis: StackAxis,
    side: StackEdgeSide,
) -> StackSpacingEdge {
    if stack_axis == axis {
        let ordered: Vec<&ViewNode> = match side {
            StackEdgeSide::Start => children.iter().collect(),
            StackEdgeSide::End => children.iter().rev().collect(),
        };
        for child in ordered {
            let edge = stack_spacing_edge(child, axis, side);
            if edge != StackSpacingEdge::NoGap {
                return edge;
            }
        }
        StackSpacingEdge::NoGap
    } else {
        let mut any = false;
        for child in children {
            match stack_spacing_edge(child, axis, side) {
                StackSpacingEdge::NoGap => {}
                StackSpacingEdge::Text => any = true,
                _ => return StackSpacingEdge::Other,
            }
        }
        if any {
            StackSpacingEdge::Text
        } else {
            StackSpacingEdge::NoGap
        }
    }
}

/// The facing edges of a neighbor pair: `first`'s end edge
/// and `second`'s start edge along `axis`.
fn facing_edges(
    first: &ViewNode,
    second: &ViewNode,
    axis: StackAxis,
) -> (StackSpacingEdge, StackSpacingEdge) {
    (
        stack_spacing_edge(first, axis, StackEdgeSide::End),
        stack_spacing_edge(second, axis, StackEdgeSide::Start),
    )
}

/// The default gap between two neighbors in a stack on
/// `axis`: 0 beside a sheet, alert or empty view; in a
/// vertical stack also 0 beside a `Spacer` and when both
/// neighbors present text at the facing edges;
/// `DEFAULT_STACK_SPACING` otherwise. Every `HStack` pair
/// without a no-gap edge gaps by the uniform default.
pub fn default_stack_spacing(first: &ViewNode, second: &ViewNode, axis: StackAxis) -> f32 {
    let (first_edge, second_edge) = facing_edges(first, second, axis);
    if first_edge == StackSpacingEdge::NoGap || second_edge == StackSpacingEdge::NoGap {
        return 0.0;
    }
    if axis == StackAxis::Vertical {
        if first_edge == StackSpacingEdge::Spacer || second_edge == StackSpacingEdge::Spacer {
            return 0.0;
        }
        if first_edge == StackSpacingEdge::Text && second_edge == StackSpacingEdge::Text {
            return 0.0;
        }
    }
    DEFAULT_STACK_SPACING
}

/// The gap after each child but the last. An explicit
/// `spacing` is the uniform gap for every pair; `None`
/// applies the per-neighbor default rule. Either way a pair
/// beside a sheet, alert or empty view takes no gap: those
/// views do not participate in stack spacing.
pub fn stack_gaps(children: &[ViewNode], axis: StackAxis, spacing: Option<f32>) -> Vec<f32> {
    children
        .windows(2)
        .map(|pair| match spacing {
            Some(explicit) => {
                let (first_edge, second_edge) = facing_edges(&pair[0], &pair[1], axis);
                if first_edge == StackSpacingEdge::NoGap
                    || second_edge == StackSpacingEdge::NoGap
                {
                    0.0
                } else {
                    explicit
                }
            }
            None => default_stack_spacing(&pair[0], &pair[1], axis),
        })
        .collect()
}

/// `@State`: a value that notifies listeners when it changes.
pub struct State<T: Clone + PartialEq + 'static> {
    value: Rc<RefCell<T>>,
    listeners: Rc<RefCell<Vec<Box<dyn Fn()>>>>,
}

impl<T: Clone + PartialEq + 'static> State<T> {
    pub fn new(initial: T) -> Self {
        Self {
            value: Rc::new(RefCell::new(initial)),
            listeners: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn get(&self) -> T {
        self.value.borrow().clone()
    }

    pub fn set(&self, value: T) {
        if *self.value.borrow() != value {
            *self.value.borrow_mut() = value;
            for listener in self.listeners.borrow().iter() {
                listener();
            }
        }
    }

    pub fn binding(&self) -> Binding<T> {
        let value_get = self.value.clone();
        let value_set = self.value.clone();
        let listeners = self.listeners.clone();
        Binding {
            get: Rc::new(move || value_get.borrow().clone()),
            set: Rc::new(move |v| {
                if *value_set.borrow() != v {
                    *value_set.borrow_mut() = v;
                    for listener in listeners.borrow().iter() {
                        listener();
                    }
                }
            }),
        }
    }

    pub fn on_change<F: Fn() + 'static>(&self, f: F) {
        self.listeners.borrow_mut().push(Box::new(f));
    }
}

impl<T: Clone + PartialEq + 'static> Clone for State<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            listeners: self.listeners.clone(),
        }
    }
}

/// `@Binding`: a get/set pair over some other state.
#[derive(Clone)]
pub struct Binding<T: Clone + 'static> {
    get: Rc<dyn Fn() -> T>,
    set: Rc<dyn Fn(T)>,
}

impl<T: Clone + 'static> Binding<T> {
    pub fn get(&self) -> T {
        (self.get)()
    }

    pub fn set(&self, value: T) {
        (self.set)(value);
    }
}

/// `@ObservedObject`: a value that publishes a change event when
/// mutated through `update`. Read through `with`.
pub struct ObservedObject<T: 'static> {
    inner: Rc<RefCell<T>>,
    changed: PassthroughSubject<()>,
}

impl<T: 'static> ObservedObject<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Rc::new(RefCell::new(value)),
            changed: PassthroughSubject::new(),
        }
    }

    pub fn with<R, F: FnOnce(&T) -> R>(&self, f: F) -> R {
        f(&self.inner.borrow())
    }

    pub fn update<F: FnOnce(&mut T)>(&self, f: F) {
        f(&mut self.inner.borrow_mut());
        self.changed.send(());
    }

    pub fn change_publisher(&self) -> AnyPublisher<()> {
        self.changed.erase_to_any_publisher()
    }
}

/// `@EnvironmentObject`: a shared object looked up by key from the
/// environment instead of passed down the tree.
pub struct EnvironmentObject<T: 'static> {
    inner: Rc<RefCell<T>>,
}

impl<T: 'static> EnvironmentObject<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Rc::new(RefCell::new(value)),
        }
    }

    pub fn with<R, F: FnOnce(&T) -> R>(&self, f: F) -> R {
        f(&self.inner.borrow())
    }

    pub fn update<F: FnOnce(&mut T)>(&self, f: F) {
        f(&mut self.inner.borrow_mut());
    }
}

/// An observable model field, backed by Combine's `Published`.
pub struct ObservableField<T: Clone + Send + 'static> {
    published: Published<T>,
}

impl<T: Clone + Send + 'static> ObservableField<T> {
    pub fn new(initial: T) -> Self {
        Self {
            published: Published::new(initial),
        }
    }

    pub fn get(&self) -> T {
        self.published.get()
    }

    pub fn set(&self, value: T) {
        self.published.set(value);
    }

    pub fn publisher(&self) -> AnyPublisher<T> {
        self.published.publisher()
    }
}

/// `@FocusState`: which field is focused, by key. Focusing a
/// key focuses the `TextField` rendered with that key; clearing
/// it resigns first responder.
pub struct FocusState {
    focused: Rc<RefCell<Option<String>>>,
}

impl FocusState {
    pub fn new() -> Self {
        Self {
            focused: Rc::new(RefCell::new(None)),
        }
    }

    pub fn focus(&self, key: &str) {
        *self.focused.borrow_mut() = Some(key.to_string());
    }

    pub fn clear(&self) {
        *self.focused.borrow_mut() = None;
    }

    pub fn focused(&self) -> Option<String> {
        self.focused.borrow().clone()
    }
}

impl Default for FocusState {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for FocusState {
    fn clone(&self) -> Self {
        Self {
            focused: self.focused.clone(),
        }
    }
}

/// `withAnimation`: an animation applied to a state change.
/// The runtime records the animation and runs the change; it does
/// not interpolate frames, it records what was animated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationCurve {
    EaseInOut,
    EaseIn,
    EaseOut,
    Linear,
    Spring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Animation {
    pub duration_ms: u64,
    pub curve: AnimationCurve,
}

impl Animation {
    pub fn ease_in_out(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            curve: AnimationCurve::EaseInOut,
        }
    }

    pub fn linear(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            curve: AnimationCurve::Linear,
        }
    }

    pub fn spring(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            curve: AnimationCurve::Spring,
        }
    }
}

/// One recorded `withAnimation` call: the animation and a short
/// description of the state change it wrapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnimationRecord {
    pub animation: Animation,
    pub description: String,
}

/// Environment values: a string map keyed by the SwiftUI
/// environment key (`colorScheme`, `locale`, `sizeCategory`,
/// `layoutDirection`, ...). `ViewNode::Environment` writes one
/// entry while rendering its subtree.
#[derive(Debug, Clone, Default)]
pub struct EnvironmentValues {
    values: HashMap<String, String>,
}

impl EnvironmentValues {
    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), value.to_string());
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|s| s.as_str())
    }

    pub fn color_scheme(&self) -> Option<&str> {
        self.get("colorScheme")
    }

    pub fn locale(&self) -> Option<&str> {
        self.get("locale")
    }

    pub fn size_category(&self) -> Option<&str> {
        self.get("sizeCategory")
    }
}

/// The renderer: turns a `ViewNode` tree into UIKit views.
pub struct SwiftUIRuntime {
    pub ui: UIKitRuntime,
    actions: HashMap<ViewId, Rc<dyn Fn()>>,
    nav_links: HashMap<ViewId, (NavigationControllerId, ViewNode)>,
    root_view: Option<ViewId>,
    nav_controller: Option<NavigationControllerId>,
    render_count: u32,
    /// Font size imposed by an enclosing `.font` modifier
    /// while rendering its subtree.
    render_font: Option<f32>,
    /// Background imposed by an enclosing `.background`
    /// modifier while rendering its subtree. Controls that
    /// paint against their surroundings (a `Divider`'s
    /// separator color, a `Stepper`'s label) read it: they
    /// inherit the surface around them instead of painting
    /// a fixed color of their own. The root surface is the
    /// system background (white).
    render_background: CGColor,
    stack_paths: HashMap<NavigationControllerId, Vec<String>>,
    presented_sheet: Option<(ControllerId, ViewId)>,
    tab_view: Option<TabBarControllerId>,
    animations: Vec<AnimationRecord>,
    environment: EnvironmentValues,
    geometry_sizes: HashMap<ViewId, CGSize>,
    preferences: HashMap<String, String>,
    matched_geometry: Vec<(String, String, ViewId)>,
    focused_field: Option<String>,
    toolbar_items: Vec<String>,
    dialogs: Vec<(String, Vec<String>)>,
    dialog_choices: Vec<(String, String)>,
    search_query: Option<String>,
    refresh_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    refresh_count: u32,
    charts: HashMap<ViewId, Vec<ChartMark>>,
    maps: HashMap<ViewId, (MapRegion, Vec<MapAnnotation>, bool)>,
    picker_selections: HashMap<ViewId, Vec<String>>,
    share_links: HashMap<ViewId, (String, String)>,
    content_unavailable: Option<(String, String)>,
    scroll_positions: HashMap<ViewId, f32>,
    on_change_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    change_count: u32,
    task_runs: u32,
    presented_full_screen_cover: Option<(ControllerId, ViewId)>,
    presented_popover: Option<(ControllerId, ViewId)>,
    menus: HashMap<ViewId, Vec<String>>,
    menu_choices: Vec<(ViewId, String)>,
    swipe_actions: HashMap<ViewId, (SwipeEdge, Vec<String>)>,
    swipe_invocations: Vec<(ViewId, String)>,
    navigation_title: Option<String>,
    tab_items: HashMap<ViewId, (String, Option<String>)>,
    badges: HashMap<ViewId, String>,
    appear_count: u32,
    disappear_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    disappear_count: u32,
    receive_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    receive_count: u32,
    environment_objects: HashMap<String, String>,
    focused_bindings: HashMap<ViewId, String>,
    keyboard_shortcuts: HashMap<ViewId, (String, Vec<String>, Rc<dyn Fn()>)>,
    shortcut_count: u32,
    draggables: HashMap<ViewId, String>,
    dragging: Option<(ViewId, String)>,
    drop_destinations: HashMap<ViewId, (Vec<String>, Rc<dyn Fn(String)>)>,
    dropped: Vec<(ViewId, String)>,
    file_importers: HashMap<ViewId, (Vec<String>, Rc<dyn Fn(String)>)>,
    imported_files: Vec<(ViewId, String)>,
    file_exporters: HashMap<ViewId, (String, Rc<dyn Fn(String)>)>,
    exported_files: Vec<(ViewId, String)>,
    print_jobs: Vec<ViewId>,
    share_items: HashMap<ViewId, String>,
    shared_items: Vec<String>,
    open_url_actions: HashMap<ViewId, String>,
    opened_urls: Vec<String>,
    web_auth_sessions: HashMap<ViewId, (String, String)>,
    auth_results: Vec<(ViewId, String)>,
    hover_effects: HashMap<ViewId, HoverEffectKind>,
    hovered_views: Vec<ViewId>,
    hover_count: u32,
    focusable_views: Vec<ViewId>,
    focused_view: Option<ViewId>,
    accessibility_hidden: HashMap<ViewId, bool>,
    dynamic_type_size: Option<DynamicTypeSize>,
    preferred_color_scheme: Option<ColorScheme>,
    status_bar_hidden: bool,
    navigation_bar_hidden: bool,
    navigation_bar_back_button_hidden: bool,
    interactive_dismiss_disabled: HashMap<ViewId, bool>,
    presentation_detents: HashMap<ViewId, Vec<PresentationDetent>>,
    selected_detents: HashMap<ViewId, PresentationDetent>,
    presentation_drag_indicator: HashMap<ViewId, bool>,
    presentation_background: HashMap<ViewId, CGColor>,
    presentation_corner_radius: HashMap<ViewId, f32>,
    /// Every modifier applied to a view, in order, so a test
    /// can read back the full chain.
    applied_modifiers: HashMap<ViewId, Vec<Modifier>>,
    on_hover_actions: HashMap<ViewId, Rc<dyn Fn(bool)>>,
    hover_states: HashMap<ViewId, bool>,
    hover_event_count: u32,
    tap_gesture_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    tap_gesture_count: u32,
    long_press_actions: HashMap<ViewId, (f32, Rc<dyn Fn()>)>,
    long_press_count: u32,
    gesture_actions: HashMap<ViewId, (GestureKind, Rc<dyn Fn()>)>,
    gesture_count: u32,
    simultaneous_gesture_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    simultaneous_gesture_count: u32,
    high_priority_gesture_actions: HashMap<ViewId, Rc<dyn Fn()>>,
    high_priority_gesture_count: u32,
    sections: Vec<(Option<String>, Option<String>)>,
    foreach_items: Vec<String>,
    toggles: HashMap<ViewId, String>,
    color_pickers: HashMap<ViewId, CGColor>,
    secure_fields: Vec<ViewId>,
    progress_indeterminate: HashMap<ViewId, bool>,
    label_images: HashMap<ViewId, Option<String>>,
    links: HashMap<ViewId, String>,
    disclosure_groups: HashMap<ViewId, (String, bool)>,
    outline_items: Vec<(String, Vec<String>)>,
    lazy_stacks: Vec<ViewId>,
    scroll_reader_root: Option<ViewId>,
    scrolled_to: Option<ViewId>,
    /// Shape views, by id: the shape name they render as.
    shapes: HashMap<ViewId, String>,
    /// Gauges, by id: (label, value, min, max).
    gauges: HashMap<ViewId, (String, f64, f64, f64)>,
    /// Grids, by id: (rows, columns).
    grids: HashMap<ViewId, (usize, usize)>,
    /// Labelled content, by id: the label text.
    labeled_contents: HashMap<ViewId, String>,
    /// Timeline views, by id: the schedule interval in ms.
    timeline_intervals: HashMap<ViewId, u64>,
    /// Timeline views, by id: ticks that have elapsed.
    timeline_ticks: HashMap<ViewId, u64>,
    /// Timeline views, by id: ms carried toward the next tick.
    timeline_elapsed: HashMap<ViewId, u64>,
    /// Canvases, by id: (width, height).
    canvases: HashMap<ViewId, (f32, f32)>,
    /// Async images, by id: (url, loaded).
    async_images: HashMap<ViewId, (String, bool)>,
    /// Alerts, by id: (title, message, buttons).
    alerts: HashMap<ViewId, (String, String, Vec<String>)>,
    /// Alert button choices, in order.
    alert_choices: Vec<(ViewId, String)>,
    /// Context menus, by id: the menu items.
    context_menus: HashMap<ViewId, Vec<String>>,
    /// Context menu choices, in order.
    context_menu_choices: Vec<(ViewId, String)>,
    /// `@State` values, by key.
    state_values: HashMap<String, String>,
    /// How many times any state value changed.
    state_change_count: u32,
}

fn screen_frame() -> CGRect {
    CGRect::new(0.0, 0.0, 390.0, 844.0)
}

/// The safe area of the screen: the root view is proposed
/// this rect and centered in it, unless it ignores the safe
/// area.
fn safe_area_frame() -> CGRect {
    CGRect::new(
        0.0,
        layout::SAFE_AREA_TOP,
        390.0,
        844.0 - layout::SAFE_AREA_TOP - layout::SAFE_AREA_BOTTOM,
    )
}

/// Whether the root view ignores the safe area (an
/// `.ignoresSafeArea` on the root's modifier chain).
fn root_ignores_safe_area(node: &ViewNode) -> bool {
    match node {
        ViewNode::Modified { child, modifier } => {
            matches!(modifier, Modifier::IgnoresSafeArea(true)) || root_ignores_safe_area(child)
        }
        _ => false,
    }
}

/// The frame a root view renders into: proposed the safe
/// area (or the full screen when it ignores the safe area),
/// sized by its own measure, centered in the proposal rect.
fn root_frame_for(node: &ViewNode) -> CGRect {
    let proposal_rect = if root_ignores_safe_area(node) {
        screen_frame()
    } else {
        safe_area_frame()
    };
    let size = layout::measure(
        node,
        layout::Proposal::new(proposal_rect.width(), proposal_rect.height()),
    );
    CGRect::new(
        proposal_rect.x() + (proposal_rect.width() - size.width) / 2.0,
        proposal_rect.y() + (proposal_rect.height() - size.height) / 2.0,
        size.width,
        size.height,
    )
}

// View tags the renderer stamps on layout containers so the
// parity harness (and any geometry reader) can name nodes
// whose class alone is ambiguous.
pub(crate) const TAG_SPACER: i32 = 0x5357_0101;
pub(crate) const TAG_PADDING: i32 = 0x5357_0102;
pub(crate) const TAG_FRAME: i32 = 0x5357_0103;
pub(crate) const TAG_ZSTACK: i32 = 0x5357_0104;
pub(crate) const TAG_GRID: i32 = 0x5357_0105;
pub(crate) const TAG_COLOR: i32 = 0x5357_0106;
pub(crate) const TAG_POSITION: i32 = 0x5357_0107;
pub(crate) const TAG_DIVIDER: i32 = 0x5357_0108;

impl SwiftUIRuntime {
    pub fn new() -> Self {
        Self {
            ui: UIKitRuntime::new(),
            actions: HashMap::new(),
            nav_links: HashMap::new(),
            root_view: None,
            nav_controller: None,
            render_count: 0,
            render_font: None,
            render_background: CGColor::white(),
            stack_paths: HashMap::new(),
            presented_sheet: None,
            tab_view: None,
            animations: Vec::new(),
            environment: EnvironmentValues::default(),
            geometry_sizes: HashMap::new(),
            preferences: HashMap::new(),
            matched_geometry: Vec::new(),
            focused_field: None,
            toolbar_items: Vec::new(),
            dialogs: Vec::new(),
            dialog_choices: Vec::new(),
            search_query: None,
            refresh_actions: HashMap::new(),
            refresh_count: 0,
            charts: HashMap::new(),
            maps: HashMap::new(),
            picker_selections: HashMap::new(),
            share_links: HashMap::new(),
            content_unavailable: None,
            scroll_positions: HashMap::new(),
            on_change_actions: HashMap::new(),
            change_count: 0,
            task_runs: 0,
            presented_full_screen_cover: None,
            presented_popover: None,
            menus: HashMap::new(),
            menu_choices: Vec::new(),
            swipe_actions: HashMap::new(),
            swipe_invocations: Vec::new(),
            navigation_title: None,
            tab_items: HashMap::new(),
            badges: HashMap::new(),
            appear_count: 0,
            disappear_actions: HashMap::new(),
            disappear_count: 0,
            receive_actions: HashMap::new(),
            receive_count: 0,
            environment_objects: HashMap::new(),
            focused_bindings: HashMap::new(),
            keyboard_shortcuts: HashMap::new(),
            shortcut_count: 0,
            draggables: HashMap::new(),
            dragging: None,
            drop_destinations: HashMap::new(),
            dropped: Vec::new(),
            file_importers: HashMap::new(),
            imported_files: Vec::new(),
            file_exporters: HashMap::new(),
            exported_files: Vec::new(),
            print_jobs: Vec::new(),
            share_items: HashMap::new(),
            shared_items: Vec::new(),
            open_url_actions: HashMap::new(),
            opened_urls: Vec::new(),
            web_auth_sessions: HashMap::new(),
            auth_results: Vec::new(),
            hover_effects: HashMap::new(),
            hovered_views: Vec::new(),
            hover_count: 0,
            focusable_views: Vec::new(),
            focused_view: None,
            accessibility_hidden: HashMap::new(),
            dynamic_type_size: None,
            preferred_color_scheme: None,
            status_bar_hidden: false,
            navigation_bar_hidden: false,
            navigation_bar_back_button_hidden: false,
            interactive_dismiss_disabled: HashMap::new(),
            presentation_detents: HashMap::new(),
            selected_detents: HashMap::new(),
            presentation_drag_indicator: HashMap::new(),
            presentation_background: HashMap::new(),
            presentation_corner_radius: HashMap::new(),
            applied_modifiers: HashMap::new(),
            on_hover_actions: HashMap::new(),
            hover_states: HashMap::new(),
            hover_event_count: 0,
            tap_gesture_actions: HashMap::new(),
            tap_gesture_count: 0,
            long_press_actions: HashMap::new(),
            long_press_count: 0,
            gesture_actions: HashMap::new(),
            gesture_count: 0,
            simultaneous_gesture_actions: HashMap::new(),
            simultaneous_gesture_count: 0,
            high_priority_gesture_actions: HashMap::new(),
            high_priority_gesture_count: 0,
            sections: Vec::new(),
            foreach_items: Vec::new(),
            toggles: HashMap::new(),
            color_pickers: HashMap::new(),
            secure_fields: Vec::new(),
            progress_indeterminate: HashMap::new(),
            label_images: HashMap::new(),
            links: HashMap::new(),
            disclosure_groups: HashMap::new(),
            outline_items: Vec::new(),
            lazy_stacks: Vec::new(),
            scroll_reader_root: None,
            scrolled_to: None,
            shapes: HashMap::new(),
            gauges: HashMap::new(),
            grids: HashMap::new(),
            labeled_contents: HashMap::new(),
            timeline_intervals: HashMap::new(),
            timeline_ticks: HashMap::new(),
            timeline_elapsed: HashMap::new(),
            canvases: HashMap::new(),
            async_images: HashMap::new(),
            alerts: HashMap::new(),
            alert_choices: Vec::new(),
            context_menus: HashMap::new(),
            context_menu_choices: Vec::new(),
            state_values: HashMap::new(),
            state_change_count: 0,
        }
    }

    pub fn root_view(&self) -> Option<ViewId> {
        self.root_view
    }

    pub fn nav_controller(&self) -> Option<NavigationControllerId> {
        self.nav_controller
    }

    pub fn render_count(&self) -> u32 {
        self.render_count
    }

    /// The path of a navigation stack: the root title first, then
    /// one title per pushed destination. Empty for an unknown nav.
    pub fn stack_path(&self, nav: NavigationControllerId) -> &[String] {
        self.stack_paths
            .get(&nav)
            .map(|p| p.as_slice())
            .unwrap_or(&[])
    }

    /// The tab bar controller of the last rendered `TabView`.
    pub fn tab_view(&self) -> Option<TabBarControllerId> {
        self.tab_view
    }

    /// The presented sheet, if any: its controller and its view.
    pub fn presented_sheet(&self) -> Option<(ControllerId, ViewId)> {
        self.presented_sheet
    }

    pub fn sheet_presented(&self) -> bool {
        self.presented_sheet.is_some()
    }

    /// Animations recorded by `with_animation`, in order.
    pub fn animations(&self) -> &[AnimationRecord] {
        &self.animations
    }

    /// The runtime's environment values.
    pub fn environment(&self) -> &EnvironmentValues {
        &self.environment
    }

    pub fn set_environment_value(&mut self, key: &str, value: &str) {
        self.environment.set(key, value);
    }

    pub fn environment_value(&self, key: &str) -> Option<&str> {
        self.environment.get(key)
    }

    /// The size a `GeometryReader` view was offered, if it was
    /// rendered.
    pub fn geometry_size(&self, id: ViewId) -> Option<CGSize> {
        self.geometry_sizes.get(&id).copied()
    }

    /// A preference value bubbled up by a `PreferenceKey` node.
    pub fn preference_value(&self, key: &str) -> Option<&str> {
        self.preferences.get(key).map(|s| s.as_str())
    }

    /// Pairs of views sharing the same (`id`, `namespace`)
    /// `matchedGeometryEffect`: each pair is a source and a
    /// destination for one geometry animation.
    pub fn matched_geometry_pairs(&self) -> Vec<(ViewId, ViewId)> {
        let mut pairs = Vec::new();
        for (i, (id, ns, view)) in self.matched_geometry.iter().enumerate() {
            for (other_id, other_ns, other_view) in self.matched_geometry.iter().skip(i + 1) {
                if id == other_id && ns == other_ns {
                    pairs.push((*view, *other_view));
                }
            }
        }
        pairs
    }

    /// Copy a `@FocusState` value into the runtime: the next
    /// render focuses the matching text field.
    pub fn set_focus(&mut self, focus: &FocusState) {
        self.focused_field = focus.focused();
    }

    /// The currently focused field key, if any.
    pub fn focused_field(&self) -> Option<&str> {
        self.focused_field.as_deref()
    }

    /// Toolbar items recorded by `Toolbar` nodes, in render order.
    pub fn toolbar_items(&self) -> &[String] {
        &self.toolbar_items
    }

    /// Confirmation dialogs recorded by `ConfirmationDialog`
    /// nodes: title and buttons.
    pub fn dialogs(&self) -> &[(String, Vec<String>)] {
        &self.dialogs
    }

    /// Pick a button on a presented confirmation dialog. Records
    /// the choice and returns true; false when the dialog or the
    /// button does not exist.
    pub fn choose_dialog_button(&mut self, title: &str, label: &str) -> bool {
        let Some((_, buttons)) = self.dialogs.iter().find(|(t, _)| t == title) else {
            return false;
        };
        if !buttons.iter().any(|b| b == label) {
            return false;
        }
        self.dialog_choices
            .push((title.to_string(), label.to_string()));
        true
    }

    /// Choices made through `choose_dialog_button`, in order.
    pub fn dialog_choices(&self) -> &[(String, String)] {
        &self.dialog_choices
    }

    /// The current `.searchable` query, if any view set one.
    pub fn search_query(&self) -> Option<&str> {
        self.search_query.as_deref()
    }

    /// Run a `Refreshable` view's refresh action. Returns false
    /// when the view has no refresh action.
    pub fn refresh(&mut self, id: ViewId) -> Result<bool, SwiftUIError> {
        let Some(action) = self.refresh_actions.get(&id).cloned() else {
            return Ok(false);
        };
        action();
        self.refresh_count += 1;
        Ok(true)
    }

    /// How many times a refresh action has run.
    pub fn refresh_count(&self) -> u32 {
        self.refresh_count
    }

    /// The marks of a rendered chart, if it was rendered.
    pub fn chart_marks(&self, id: ViewId) -> Option<&[ChartMark]> {
        self.charts.get(&id).map(|m| m.as_slice())
    }

    /// How many points a rendered chart holds.
    pub fn chart_point_count(&self, id: ViewId) -> usize {
        self.charts.get(&id).map(|m| m.len()).unwrap_or(0)
    }

    /// The sum of a rendered chart's mark values.
    pub fn chart_total(&self, id: ViewId) -> f64 {
        self.charts
            .get(&id)
            .map(|m| m.iter().map(|mark| mark.value).sum())
            .unwrap_or(0.0)
    }

    /// A rendered map's region, annotations, and whether it shows
    /// the user location.
    pub fn map_state(
        &self,
        id: ViewId,
    ) -> Option<&(MapRegion, Vec<MapAnnotation>, bool)> {
        self.maps.get(&id)
    }

    /// The current selection of a rendered photos picker.
    pub fn picker_selection(&self, id: ViewId) -> Option<&[String]> {
        self.picker_selections.get(&id).map(|s| s.as_slice())
    }

    /// Change a photos picker's selection. False when the view is
    /// not a picker.
    pub fn select_photos(&mut self, id: ViewId, items: Vec<String>) -> bool {
        let Some(selection) = self.picker_selections.get_mut(&id) else {
            return false;
        };
        *selection = items;
        true
    }

    /// A rendered share link's item and preview.
    pub fn share_link(&self, id: ViewId) -> Option<&(String, String)> {
        self.share_links.get(&id)
    }

    /// The content-unavailable placeholder, if one rendered:
    /// its title and description.
    pub fn content_unavailable(&self) -> Option<&(String, String)> {
        self.content_unavailable.as_ref()
    }

    /// A scroll view's recorded scroll offset along y.
    pub fn scroll_position(&self, id: ViewId) -> Option<f32> {
        self.scroll_positions.get(&id).copied()
    }

    /// Move a `.scrollPosition` view to a new offset. False
    /// when the view is not a scroll-position view.
    pub fn set_scroll_position(&mut self, id: ViewId, y: f32) -> Result<bool, SwiftUIError> {
        if !self.scroll_positions.contains_key(&id) {
            return Ok(false);
        }
        self.ui.set_content_offset(id, CGPoint::new(0.0, y))?;
        self.scroll_positions.insert(id, y);
        Ok(true)
    }

    /// Run an `.onChange` view's action. False when the view has
    /// no on-change action.
    pub fn trigger_change(&mut self, id: ViewId) -> bool {
        let Some(action) = self.on_change_actions.get(&id).cloned() else {
            return false;
        };
        action();
        self.change_count += 1;
        true
    }

    /// How many times an on-change action has run.
    pub fn change_count(&self) -> u32 {
        self.change_count
    }

    /// How many `.task` actions have run.
    pub fn task_runs(&self) -> u32 {
        self.task_runs
    }

    /// How many `.onAppear` actions have run.
    pub fn appear_count(&self) -> u32 {
        self.appear_count
    }

    /// Run an `OnDisappear` view's action. Returns false when
    /// the view has no disappear action.
    pub fn trigger_disappear(&mut self, id: ViewId) -> bool {
        let Some(action) = self.disappear_actions.get(&id).cloned() else {
            return false;
        };
        action();
        self.disappear_count += 1;
        true
    }

    /// How many `.onDisappear` actions have run.
    pub fn disappear_count(&self) -> u32 {
        self.disappear_count
    }

    /// Run an `OnReceive` view's action, the way a publisher
    /// emitting would. Returns false when the view has no
    /// receive action.
    pub fn send_receive(&mut self, id: ViewId) -> bool {
        let Some(action) = self.receive_actions.get(&id).cloned() else {
            return false;
        };
        action();
        self.receive_count += 1;
        true
    }

    /// How many `.onReceive` actions have run.
    pub fn receive_count(&self) -> u32 {
        self.receive_count
    }

    /// An object recorded by an `EnvironmentObject` node.
    pub fn environment_object(&self, key: &str) -> Option<&str> {
        self.environment_objects.get(key).map(|s| s.as_str())
    }

    /// True when the view rendered with `.focused` is the
    /// currently focused one.
    pub fn is_focused(&self, id: ViewId) -> bool {
        self.focused_bindings
            .get(&id)
            .is_some_and(|k| self.focused_field.as_ref() == Some(k))
    }

    /// Focus a view by its `.focused` key. Returns false when
    /// no rendered view carries that key.
    pub fn focus_key(&mut self, key: &str) -> bool {
        if !self.focused_bindings.values().any(|k| k == key) {
            return false;
        }
        self.focused_field = Some(key.to_string());
        true
    }

    /// Run a `KeyboardShortcut` view's action. Returns false
    /// when no rendered shortcut matches the key and modifiers.
    pub fn press_shortcut(&mut self, key: &str, modifiers: &[&str]) -> bool {
        let found = self.keyboard_shortcuts.iter().find_map(|(_, (k, mods, action))| {
            if k == key && mods.iter().map(|m| m.as_str()).collect::<Vec<_>>() == modifiers {
                Some(action.clone())
            } else {
                None
            }
        });
        let Some(action) = found else {
            return false;
        };
        action();
        self.shortcut_count += 1;
        true
    }

    /// How many keyboard shortcut actions have run.
    pub fn shortcut_count(&self) -> u32 {
        self.shortcut_count
    }

    /// Start dragging a `Draggable` view. Returns its payload,
    /// or None when the view is not draggable.
    pub fn start_drag(&mut self, id: ViewId) -> Option<String> {
        let payload = self.draggables.get(&id).cloned()?;
        self.dragging = Some((id, payload.clone()));
        Some(payload)
    }

    /// The drag in progress, if any: view id and payload.
    pub fn dragging(&self) -> Option<(ViewId, String)> {
        self.dragging.clone()
    }

    /// Drop a payload on a `DropDestination` view. Runs the
    /// action when the payload's type is accepted. The payload
    /// is `type:content`; the type is the part before the first
    /// colon. Returns false when the view is not a drop
    /// destination or rejects the type.
    pub fn drop(&mut self, id: ViewId, payload: &str) -> bool {
        let Some((types, action)) = self.drop_destinations.get(&id).cloned() else {
            return false;
        };
        let payload_type = payload.split(':').next().unwrap_or("");
        if !types.iter().any(|t| t == payload_type) {
            return false;
        }
        action(payload.to_string());
        self.dropped.push((id, payload.to_string()));
        true
    }

    /// Payloads dropped on views, in order.
    pub fn dropped(&self) -> &[(ViewId, String)] {
        &self.dropped
    }

    /// Pick a file in a `FileImporter` view. Runs the action
    /// with the path. Returns false when the view is not an
    /// importer.
    pub fn import_file(&mut self, id: ViewId, path: &str) -> bool {
        let Some((_, action)) = self.file_importers.get(&id).cloned() else {
            return false;
        };
        action(path.to_string());
        self.imported_files.push((id, path.to_string()));
        true
    }

    /// Files picked through file importers, in order.
    pub fn imported_files(&self) -> &[(ViewId, String)] {
        &self.imported_files
    }

    /// Export a document from a `FileExporter` view. Runs the
    /// action with the destination path. Returns false when the
    /// view is not an exporter.
    pub fn export_file(&mut self, id: ViewId, path: &str) -> bool {
        let Some((_, action)) = self.file_exporters.get(&id).cloned() else {
            return false;
        };
        action(path.to_string());
        self.exported_files.push((id, path.to_string()));
        true
    }

    /// Files written through file exporters, in order.
    pub fn exported_files(&self) -> &[(ViewId, String)] {
        &self.exported_files
    }

    /// Views recorded by `.print` nodes, in render order.
    pub fn print_jobs(&self) -> &[ViewId] {
        &self.print_jobs
    }

    /// Share a `Share` view's item. Returns false when the view
    /// is not a share view.
    pub fn share(&mut self, id: ViewId) -> bool {
        let Some(item) = self.share_items.get(&id).cloned() else {
            return false;
        };
        self.shared_items.push(item);
        true
    }

    /// Items shared through `.share`, in order.
    pub fn shared_items(&self) -> &[String] {
        &self.shared_items
    }

    /// Open a `OpenURL` view's URL. Returns the URL, or None
    /// when the view is not an open-URL view.
    pub fn open_url(&mut self, id: ViewId) -> Option<String> {
        let url = self.open_url_actions.get(&id).cloned()?;
        self.opened_urls.push(url.clone());
        Some(url)
    }

    /// URLs opened through `.openURL`, in order.
    pub fn opened_urls(&self) -> &[String] {
        &self.opened_urls
    }

    /// Start a `WebAuthenticationSession` view's session.
    /// Returns the canned callback URL for the session's scheme,
    /// or None when the view is not an auth session view.
    pub fn start_auth_session(&mut self, id: ViewId) -> Option<String> {
        let (_, scheme) = self.web_auth_sessions.get(&id).cloned()?;
        let callback = format!("{scheme}://callback?code=auth-42");
        self.auth_results.push((id, callback.clone()));
        Some(callback)
    }

    /// Callback URLs produced by auth sessions, in order.
    pub fn auth_results(&self) -> &[(ViewId, String)] {
        &self.auth_results
    }

    /// The hover effect recorded for a view, if any.
    pub fn hover_effect(&self, id: ViewId) -> Option<HoverEffectKind> {
        self.hover_effects.get(&id).copied()
    }

    /// Views with a hover effect, in id order.
    pub fn hover_effect_views(&self) -> Vec<ViewId> {
        let mut ids: Vec<ViewId> = self.hover_effects.keys().copied().collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// Mark a view hovered. True when the view has a hover
    /// effect; a view without one cannot be hovered. Hovering
    /// the same view again counts again: each hover is an event.
    pub fn apply_hover(&mut self, id: ViewId) -> bool {
        if !self.hover_effects.contains_key(&id) {
            return false;
        }
        self.hovered_views.push(id);
        self.hover_count += 1;
        true
    }

    /// Views hovered so far, in hover order.
    pub fn hovered_views(&self) -> &[ViewId] {
        &self.hovered_views
    }

    /// How many hovers have been applied.
    pub fn hover_count(&self) -> u32 {
        self.hover_count
    }

    /// Views that can take keyboard focus, in render order.
    pub fn focusable_views(&self) -> &[ViewId] {
        &self.focusable_views
    }

    /// Move keyboard focus to a focusable view. True when the
    /// view is focusable; focus leaves the previous view.
    pub fn set_focused_view(&mut self, id: ViewId) -> bool {
        if !self.focusable_views.contains(&id) {
            return false;
        }
        self.focused_view = Some(id);
        true
    }

    /// The view with keyboard focus, if any.
    pub fn focused_view(&self) -> Option<ViewId> {
        self.focused_view
    }

    /// Whether a view is hidden from VoiceOver.
    pub fn accessibility_hidden(&self, id: ViewId) -> Option<bool> {
        self.accessibility_hidden.get(&id).copied()
    }

    /// The dynamic type size rendered, if any.
    pub fn dynamic_type_size(&self) -> Option<DynamicTypeSize> {
        self.dynamic_type_size
    }

    /// The preferred color scheme rendered, if any.
    pub fn preferred_color_scheme(&self) -> Option<ColorScheme> {
        self.preferred_color_scheme
    }

    /// Whether the status bar is hidden.
    pub fn status_bar_hidden(&self) -> bool {
        self.status_bar_hidden
    }

    /// Whether the navigation bar is hidden.
    pub fn navigation_bar_hidden(&self) -> bool {
        self.navigation_bar_hidden
    }

    /// Whether the navigation back button is hidden.
    pub fn navigation_bar_back_button_hidden(&self) -> bool {
        self.navigation_bar_back_button_hidden
    }

    /// Whether a view blocks interactive dismissal.
    pub fn interactive_dismiss_disabled(&self, id: ViewId) -> Option<bool> {
        self.interactive_dismiss_disabled.get(&id).copied()
    }

    /// The detents a view offers, if any.
    pub fn presentation_detents(&self, id: ViewId) -> Option<&[PresentationDetent]> {
        self.presentation_detents.get(&id).map(|d| d.as_slice())
    }

    /// Pick one of a view's detents. True when the detent is
    /// listed for the view; the previous pick is replaced.
    pub fn select_detent(&mut self, id: ViewId, detent: PresentationDetent) -> bool {
        match self.presentation_detents.get(&id) {
            Some(list) if list.contains(&detent) => {
                self.selected_detents.insert(id, detent);
                true
            }
            _ => false,
        }
    }

    /// The detent picked for a view, if any.
    pub fn selected_detent(&self, id: ViewId) -> Option<PresentationDetent> {
        self.selected_detents.get(&id).copied()
    }

    /// Whether a view shows the drag indicator.
    pub fn presentation_drag_indicator(&self, id: ViewId) -> Option<bool> {
        self.presentation_drag_indicator.get(&id).copied()
    }

    /// The background colour recorded for a view.
    pub fn presentation_background(&self, id: ViewId) -> Option<CGColor> {
        self.presentation_background.get(&id).copied()
    }

    /// The corner radius recorded for a view.
    pub fn presentation_corner_radius(&self, id: ViewId) -> Option<f32> {
        self.presentation_corner_radius.get(&id).copied()
    }

    /// Modifiers applied to a view, in order. Empty when the
    /// view has none.
    pub fn modifiers_for(&self, id: ViewId) -> &[Modifier] {
        self.applied_modifiers
            .get(&id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// The last modifier of a given shape applied to a view.
    /// The caller matches on it; `None` means it was never
    /// applied.
    pub fn modifier_of<F>(&self, id: ViewId, f: F) -> Option<&Modifier>
    where
        F: Fn(&Modifier) -> bool,
    {
        self.applied_modifiers
            .get(&id)
            .and_then(|mods| mods.iter().rev().find(|m| f(m)))
    }

    /// Whether the view is disabled by a `.disabled(true)`.
    pub fn is_disabled(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::Disabled(_))),
            Some(Modifier::Disabled(true))
        )
    }

    /// Whether the view takes hits. True unless a
    /// `.allowsHitTesting(false)` was applied.
    pub fn allows_hit_testing(&self, id: ViewId) -> bool {
        match self.modifier_of(id, |m| matches!(m, Modifier::AllowsHitTesting(_))) {
            Some(Modifier::AllowsHitTesting(allowed)) => *allowed,
            _ => true,
        }
    }

    /// The opacity of the view, from its alpha.
    pub fn opacity_of(&self, id: ViewId) -> Option<f32> {
        self.ui.view(id).ok().map(|v| v.alpha)
    }

    /// The blur radius of the view, if a `.blur` was applied.
    pub fn blur_of(&self, id: ViewId) -> Option<f32> {
        match self.modifier_of(id, |m| matches!(m, Modifier::Blur(_))) {
            Some(Modifier::Blur(radius)) => Some(*radius),
            _ => None,
        }
    }

    /// The rotation in degrees of the view, if a
    /// `.rotationEffect` was applied.
    pub fn rotation_of(&self, id: ViewId) -> Option<f32> {
        match self.modifier_of(id, |m| matches!(m, Modifier::RotationEffect(_))) {
            Some(Modifier::RotationEffect(degrees)) => Some(*degrees),
            _ => None,
        }
    }

    /// The scale of the view, if a `.scaleEffect` was applied.
    pub fn scale_of(&self, id: ViewId) -> Option<f32> {
        match self.modifier_of(id, |m| matches!(m, Modifier::ScaleEffect(_))) {
            Some(Modifier::ScaleEffect(scale)) => Some(*scale),
            _ => None,
        }
    }

    /// The transition of the view, if a `.transition` was
    /// applied.
    pub fn transition_of(&self, id: ViewId) -> Option<&TransitionKind> {
        match self.modifier_of(id, |m| matches!(m, Modifier::Transition(_))) {
            Some(Modifier::Transition(kind)) => Some(kind),
            _ => None,
        }
    }

    /// The animation of the view, if an `.animation` was applied.
    pub fn animation_of(&self, id: ViewId) -> Option<AnimationKind> {
        match self.modifier_of(id, |m| matches!(m, Modifier::Animation(_))) {
            Some(Modifier::Animation(kind)) => Some(*kind),
            _ => None,
        }
    }

    /// The font weight of the view, if a `.fontWeight` was applied.
    pub fn font_weight_of(&self, id: ViewId) -> Option<&str> {
        match self.modifier_of(id, |m| matches!(m, Modifier::FontWeight(_))) {
            Some(Modifier::FontWeight(weight)) => Some(weight.as_str()),
            _ => None,
        }
    }

    /// The line limit of the view, if a `.lineLimit` was applied.
    pub fn line_limit_of(&self, id: ViewId) -> Option<Option<usize>> {
        match self.modifier_of(id, |m| matches!(m, Modifier::LineLimit(_))) {
            Some(Modifier::LineLimit(limit)) => Some(*limit),
            _ => None,
        }
    }

    /// The multiline text alignment of the view, if one was applied.
    pub fn multiline_text_alignment_of(&self, id: ViewId) -> Option<&str> {
        match self.modifier_of(id, |m| matches!(m, Modifier::MultilineTextAlignment(_))) {
            Some(Modifier::MultilineTextAlignment(alignment)) => Some(alignment.as_str()),
            _ => None,
        }
    }

    /// The foreground style of the view, if one was applied.
    pub fn foreground_style_of(&self, id: ViewId) -> Option<&str> {
        match self.modifier_of(id, |m| matches!(m, Modifier::ForegroundStyle(_))) {
            Some(Modifier::ForegroundStyle(style)) => Some(style.as_str()),
            _ => None,
        }
    }

    /// The tint color of the view, if a `.tint` was applied.
    pub fn tint_of(&self, id: ViewId) -> Option<&CGColor> {
        match self.modifier_of(id, |m| matches!(m, Modifier::Tint(_))) {
            Some(Modifier::Tint(color)) => Some(color),
            _ => None,
        }
    }

    /// Whether the view ignores the safe area.
    pub fn ignores_safe_area(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::IgnoresSafeArea(_))),
            Some(Modifier::IgnoresSafeArea(true))
        )
    }

    /// Whether the view's scrolling is disabled.
    pub fn is_scroll_disabled(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::ScrollDisabled(_))),
            Some(Modifier::ScrollDisabled(true))
        )
    }

    /// Whether text in the view is selectable.
    pub fn text_selection(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::TextSelection(_))),
            Some(Modifier::TextSelection(true))
        )
    }

    /// The kerning of the view, if a `.kerning` was applied.
    pub fn kerning_of(&self, id: ViewId) -> Option<f32> {
        match self.modifier_of(id, |m| matches!(m, Modifier::Kerning(_))) {
            Some(Modifier::Kerning(kern)) => Some(*kern),
            _ => None,
        }
    }

    /// Whether the view's text is bold.
    pub fn is_bold(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::Bold(_))),
            Some(Modifier::Bold(true))
        )
    }

    /// Whether the view's text is italic.
    pub fn is_italic(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::Italic(_))),
            Some(Modifier::Italic(true))
        )
    }

    /// Whether the view's text is underlined.
    pub fn is_underlined(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::Underline(_))),
            Some(Modifier::Underline(true))
        )
    }

    /// Whether the view's text is struck through.
    pub fn is_struck_through(&self, id: ViewId) -> bool {
        matches!(
            self.modifier_of(id, |m| matches!(m, Modifier::Strikethrough(_))),
            Some(Modifier::Strikethrough(true))
        )
    }

    /// The shape name of a shape view, if it is one.
    pub fn shape_of(&self, id: ViewId) -> Option<&str> {
        self.shapes.get(&id).map(|s| s.as_str())
    }

    /// The gauge data of a gauge view: (label, value, min, max).
    pub fn gauge_of(&self, id: ViewId) -> Option<&(String, f64, f64, f64)> {
        self.gauges.get(&id)
    }

    /// The grid size of a grid view: (rows, columns).
    pub fn grid_of(&self, id: ViewId) -> Option<(usize, usize)> {
        self.grids.get(&id).copied()
    }

    /// The label of a labelled-content view.
    pub fn labeled_content_of(&self, id: ViewId) -> Option<&str> {
        self.labeled_contents.get(&id).map(|s| s.as_str())
    }

    /// The schedule interval of a timeline view, in ms.
    pub fn timeline_interval_of(&self, id: ViewId) -> Option<u64> {
        self.timeline_intervals.get(&id).copied()
    }

    /// How many timeline ticks have elapsed for the view.
    pub fn timeline_ticks_of(&self, id: ViewId) -> u64 {
        self.timeline_ticks.get(&id).copied().unwrap_or(0)
    }

    /// Advance a timeline view's clock by `ms`, counting a tick
    /// each time the interval elapses. Returns the ticks counted.
    pub fn advance_timeline(&mut self, id: ViewId, ms: u64) -> u64 {
        let interval = match self.timeline_intervals.get(&id).copied() {
            Some(i) if i > 0 => i,
            _ => return 0,
        };
        let elapsed = self.timeline_elapsed.entry(id).or_insert(0);
        *elapsed += ms;
        let ticks = *elapsed / interval;
        *elapsed %= interval;
        let total = self.timeline_ticks.entry(id).or_insert(0);
        *total += ticks;
        ticks
    }

    /// The size of a canvas view: (width, height).
    pub fn canvas_of(&self, id: ViewId) -> Option<(f32, f32)> {
        self.canvases.get(&id).copied()
    }

    /// The async image data of an image view: (url, loaded).
    pub fn async_image_of(&self, id: ViewId) -> Option<&(String, bool)> {
        self.async_images.get(&id)
    }

    /// Mark an async image loaded. False when the view is not one.
    pub fn complete_async_image(&mut self, id: ViewId) -> bool {
        match self.async_images.get_mut(&id) {
            Some(entry) => {
                entry.1 = true;
                true
            }
            None => false,
        }
    }

    /// The alert data of an alert view: (title, message, buttons).
    pub fn alert_of(&self, id: ViewId) -> Option<&(String, String, Vec<String>)> {
        self.alerts.get(&id)
    }

    /// Choose an alert button. Records the choice; false when
    /// the view is not an alert or the button is not listed.
    pub fn choose_alert_button(&mut self, id: ViewId, button: &str) -> bool {
        let listed = self
            .alerts
            .get(&id)
            .map(|(_, _, buttons)| buttons.iter().any(|b| b == button))
            .unwrap_or(false);
        if listed {
            self.alert_choices.push((id, button.to_string()));
        }
        listed
    }

    /// The context menu items of a view.
    pub fn context_menu_of(&self, id: ViewId) -> Option<&[String]> {
        self.context_menus.get(&id).map(|v| v.as_slice())
    }

    /// Choose a context menu item. Records the choice; false
    /// when the view has no such menu item.
    pub fn choose_context_menu_item(&mut self, id: ViewId, item: &str) -> bool {
        let listed = self
            .context_menus
            .get(&id)
            .map(|items| items.iter().any(|i| i == item))
            .unwrap_or(false);
        if listed {
            self.context_menu_choices.push((id, item.to_string()));
        }
        listed
    }

    /// The current value of a `@State` key.
    pub fn state(&self, key: &str) -> Option<&str> {
        self.state_values.get(key).map(|s| s.as_str())
    }

    /// Change a `@State` value, counting the change.
    pub fn set_state(&mut self, key: &str, value: &str) {
        self.state_values.insert(key.to_string(), value.to_string());
        self.state_change_count += 1;
    }

    /// How many times any state value changed.
    pub fn state_change_count(&self) -> u32 {
        self.state_change_count
    }

    /// The environment keys currently set.
    pub fn environment_keys(&self) -> Vec<String> {
        self.environment.values.keys().cloned().collect()
    }

    /// Drive a hover event: run the view's `.onHover` action
    /// with `hovering` and record the state. False when the view
    /// has no `.onHover`.
    pub fn trigger_hover(&mut self, id: ViewId, hovering: bool) -> bool {
        let action = match self.on_hover_actions.get(&id) {
            Some(action) => action.clone(),
            None => return false,
        };
        self.hover_states.insert(id, hovering);
        self.hover_event_count += 1;
        action(hovering);
        true
    }

    /// Whether the pointer is over the view, if it has an
    /// `.onHover`.
    pub fn hover_state(&self, id: ViewId) -> Option<bool> {
        self.hover_states.get(&id).copied()
    }

    /// Hover events driven so far.
    pub fn hover_event_count(&self) -> u32 {
        self.hover_event_count
    }

    /// Drive a tap gesture: run the view's `.onTapGesture`
    /// action. False when the view has none.
    pub fn trigger_tap_gesture(&mut self, id: ViewId) -> bool {
        let action = match self.tap_gesture_actions.get(&id) {
            Some(action) => action.clone(),
            None => return false,
        };
        self.tap_gesture_count += 1;
        action();
        true
    }

    /// Tap gestures driven so far.
    pub fn tap_gesture_count(&self) -> u32 {
        self.tap_gesture_count
    }

    /// Drive a long press: run the view's `.onLongPressGesture`
    /// action. False when the view has none.
    pub fn trigger_long_press(&mut self, id: ViewId) -> bool {
        let action = match self.long_press_actions.get(&id) {
            Some((_, action)) => action.clone(),
            None => return false,
        };
        self.long_press_count += 1;
        action();
        true
    }

    /// Long presses driven so far.
    pub fn long_press_count(&self) -> u32 {
        self.long_press_count
    }

    /// The minimum press length of the view's
    /// `.onLongPressGesture`, if it has one.
    pub fn long_press_minimum_duration(&self, id: ViewId) -> Option<f32> {
        self.long_press_actions.get(&id).map(|(d, _)| *d)
    }

    /// Drive a gesture: run the view's `.gesture` action. False
    /// when the view has none.
    pub fn trigger_gesture(&mut self, id: ViewId) -> bool {
        let action = match self.gesture_actions.get(&id) {
            Some((_, action)) => action.clone(),
            None => return false,
        };
        self.gesture_count += 1;
        action();
        true
    }

    /// The kind of the view's `.gesture`, if it has one.
    pub fn gesture_kind(&self, id: ViewId) -> Option<GestureKind> {
        self.gesture_actions.get(&id).map(|(k, _)| *k)
    }

    /// Gestures driven so far.
    pub fn gesture_count(&self) -> u32 {
        self.gesture_count
    }

    /// Drive a simultaneous gesture: run the view's
    /// `.simultaneousGesture` action. False when the view has
    /// none.
    pub fn trigger_simultaneous_gesture(&mut self, id: ViewId) -> bool {
        let action = match self.simultaneous_gesture_actions.get(&id) {
            Some(action) => action.clone(),
            None => return false,
        };
        self.simultaneous_gesture_count += 1;
        action();
        true
    }

    /// Simultaneous gestures driven so far.
    pub fn simultaneous_gesture_count(&self) -> u32 {
        self.simultaneous_gesture_count
    }

    /// Drive a high-priority gesture: run the view's
    /// `.highPriorityGesture` action. False when the view has
    /// none.
    pub fn trigger_high_priority_gesture(&mut self, id: ViewId) -> bool {
        let action = match self.high_priority_gesture_actions.get(&id) {
            Some(action) => action.clone(),
            None => return false,
        };
        self.high_priority_gesture_count += 1;
        action();
        true
    }

    /// High-priority gestures driven so far.
    pub fn high_priority_gesture_count(&self) -> u32 {
        self.high_priority_gesture_count
    }

    /// `withAnimation`: record the animation and run the state
    /// change it wraps.
    pub fn with_animation<F: FnOnce()>(
        &mut self,
        animation: Animation,
        description: &str,
        f: F,
    ) {
        self.animations.push(AnimationRecord {
            animation,
            description: description.to_string(),
        });
        f();
    }

    /// Push a destination onto a navigation stack rendered by
    /// `NavigationStack`: render the node into a new controller,
    /// push it, and append its title to the path.
    pub fn push_stack(
        &mut self,
        nav: NavigationControllerId,
        node: &ViewNode,
        title: &str,
    ) -> Result<ControllerId, SwiftUIError> {
        let controller = self.ui.create_controller("SwiftUIStackController");
        let view = self.render_node(node, screen_frame())?;
        self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
        self.ui.push_view_controller(nav, controller)?;
        self.stack_paths
            .entry(nav)
            .or_default()
            .push(title.to_string());
        Ok(controller)
    }

    /// Pop the top destination off a navigation stack. Returns
    /// the popped title, or `None` when the stack is at its root.
    pub fn pop_stack(
        &mut self,
        nav: NavigationControllerId,
    ) -> Result<Option<String>, SwiftUIError> {
        let popped = self.ui.pop_view_controller(nav)?;
        if popped.is_none() {
            return Ok(None);
        }
        let title = self
            .stack_paths
            .get_mut(&nav)
            .and_then(|p| p.pop());
        Ok(title)
    }

    /// Pop a navigation stack back to its root, returning the
    /// titles removed.
    pub fn pop_stack_to_root(
        &mut self,
        nav: NavigationControllerId,
    ) -> Result<Vec<String>, SwiftUIError> {
        let mut titles = Vec::new();
        while let Some(t) = self.pop_stack(nav)? {
            titles.push(t);
        }
        Ok(titles)
    }

    /// Dismiss the presented sheet. False when no sheet is up.
    pub fn dismiss_sheet(&mut self) -> bool {
        self.presented_sheet.take().is_some()
    }

    /// The presented full-screen cover, if any: its controller
    /// and its view.
    pub fn presented_full_screen_cover(&self) -> Option<(ControllerId, ViewId)> {
        self.presented_full_screen_cover
    }

    pub fn full_screen_cover_presented(&self) -> bool {
        self.presented_full_screen_cover.is_some()
    }

    pub fn dismiss_full_screen_cover(&mut self) -> bool {
        self.presented_full_screen_cover.take().is_some()
    }

    /// The presented popover, if any: its controller and its view.
    pub fn presented_popover(&self) -> Option<(ControllerId, ViewId)> {
        self.presented_popover
    }

    pub fn popover_presented(&self) -> bool {
        self.presented_popover.is_some()
    }

    pub fn dismiss_popover(&mut self) -> bool {
        self.presented_popover.take().is_some()
    }

    /// The items a rendered `Menu` offers, if it was rendered.
    pub fn menu_items(&self, id: ViewId) -> Option<&[String]> {
        self.menus.get(&id).map(|m| m.as_slice())
    }

    /// Pick an item on a rendered menu. Records the choice and
    /// returns true; false when the menu or the item does not exist.
    pub fn choose_menu_item(&mut self, id: ViewId, label: &str) -> bool {
        let Some(items) = self.menus.get(&id) else {
            return false;
        };
        if !items.iter().any(|i| i == label) {
            return false;
        }
        self.menu_choices.push((id, label.to_string()));
        true
    }

    /// Choices made through `choose_menu_item`, in order.
    pub fn menu_choices(&self) -> &[(ViewId, String)] {
        &self.menu_choices
    }

    /// The swipe actions recorded for a view: edge and labels.
    pub fn swipe_actions_for(&self, id: ViewId) -> Option<&(SwipeEdge, Vec<String>)> {
        self.swipe_actions.get(&id)
    }

    /// Run a swipe action on a view. Records the invocation and
    /// returns true; false when the view or the action does not exist.
    pub fn perform_swipe_action(&mut self, id: ViewId, label: &str) -> bool {
        let Some((_, actions)) = self.swipe_actions.get(&id) else {
            return false;
        };
        if !actions.iter().any(|a| a == label) {
            return false;
        }
        self.swipe_invocations.push((id, label.to_string()));
        true
    }

    /// Swipe actions invoked through `perform_swipe_action`, in order.
    pub fn swipe_invocations(&self) -> &[(ViewId, String)] {
        &self.swipe_invocations
    }

    /// The navigation title the last render recorded, if any.
    pub fn navigation_title(&self) -> Option<&str> {
        self.navigation_title.as_deref()
    }

    /// The tab item recorded for a view: label and system image.
    pub fn tab_item(&self, id: ViewId) -> Option<&(String, Option<String>)> {
        self.tab_items.get(&id)
    }

    /// The badge recorded for a view, if any.
    pub fn badge(&self, id: ViewId) -> Option<&str> {
        self.badges.get(&id).map(|s| s.as_str())
    }

    /// Select a tab in the last rendered `TabView`.
    pub fn select_tab_view(&mut self, index: usize) -> Result<bool, SwiftUIError> {
        let tab = self.tab_view.ok_or(SwiftUIError::UnknownController(0))?;
        Ok(self.ui.select_tab(tab, index)?)
    }

    /// Scroll a `ScrollView` to an offset.
    pub fn scroll_to(&mut self, id: ViewId, x: f32, y: f32) -> Result<(), SwiftUIError> {
        self.ui.set_content_offset(id, CGPoint::new(x, y))?;
        Ok(())
    }

    /// The sections the last render recorded, as
    /// (header, footer) pairs.
    pub fn sections(&self) -> &[(Option<String>, Option<String>)] {
        &self.sections
    }

    /// The items the last `ForEach` rendered.
    pub fn foreach_items(&self) -> &[String] {
        &self.foreach_items
    }

    /// The label of a toggle view, if it is one.
    pub fn toggle_label(&self, id: ViewId) -> Option<&str> {
        self.toggles.get(&id).map(|s| s.as_str())
    }

    /// Flip a toggle the way a user tapping it would.
    pub fn set_toggle(&mut self, id: ViewId, on: bool) -> Result<(), SwiftUIError> {
        self.ui
            .set_switch_on(id, on)
            .map_err(|_| SwiftUIError::NoAction(id.0))
    }

    /// The colour recorded for a colour picker view.
    pub fn color_picker_color(&self, id: ViewId) -> Option<CGColor> {
        self.color_pickers.get(&id).copied()
    }

    /// Whether the view is a secure field.
    pub fn is_secure_field(&self, id: ViewId) -> bool {
        self.secure_fields.contains(&id)
    }

    /// Whether a progress view is indeterminate (a spinner).
    pub fn progress_is_indeterminate(&self, id: ViewId) -> Option<bool> {
        self.progress_indeterminate.get(&id).copied()
    }

    /// The system image recorded for a label view.
    pub fn label_system_image(&self, id: ViewId) -> Option<&Option<String>> {
        self.label_images.get(&id)
    }

    /// Open a link view's URL the way a user tapping it would.
    pub fn open_link(&mut self, id: ViewId) -> Result<(), SwiftUIError> {
        let url = self
            .links
            .get(&id)
            .ok_or(SwiftUIError::NoAction(id.0))?
            .clone();
        self.opened_urls.push(url);
        Ok(())
    }

    /// Flip a disclosure group the way a user tapping its label
    /// would. Returns the new expanded state.
    pub fn toggle_disclosure(&mut self, id: ViewId) -> Result<bool, SwiftUIError> {
        let entry = self
            .disclosure_groups
            .get_mut(&id)
            .ok_or(SwiftUIError::NoAction(id.0))?;
        entry.1 = !entry.1;
        Ok(entry.1)
    }

    /// Whether a disclosure group is expanded.
    pub fn disclosure_is_expanded(&self, id: ViewId) -> Option<bool> {
        self.disclosure_groups.get(&id).map(|(_, open)| *open)
    }

    /// The outline items the last render recorded.
    pub fn outline_items(&self) -> &[(String, Vec<String>)] {
        &self.outline_items
    }

    /// The lazy stacks the last render recorded.
    pub fn lazy_stacks(&self) -> &[ViewId] {
        &self.lazy_stacks
    }

    /// Scroll the reader to `id`, the way a user jumping to a
    /// view would. Only valid while a `ScrollViewReader` is
    /// rendered.
    pub fn scroll_reader_to(&mut self, id: ViewId) -> Result<(), SwiftUIError> {
        if self.scroll_reader_root.is_none() {
            return Err(SwiftUIError::NoAction(id.0));
        }
        self.scrolled_to = Some(id);
        Ok(())
    }

    /// The view the reader last scrolled to.
    pub fn scrolled_to(&self) -> Option<ViewId> {
        self.scrolled_to
    }

    /// Render the tree from scratch and record it as the root.
    pub fn render(&mut self, node: &ViewNode) -> Result<ViewId, SwiftUIError> {
        self.actions.clear();
        self.nav_links.clear();
        self.nav_controller = None;
        self.stack_paths.clear();
        self.presented_sheet = None;
        self.tab_view = None;
        self.geometry_sizes.clear();
        self.preferences.clear();
        self.matched_geometry.clear();
        self.toolbar_items.clear();
        self.dialogs.clear();
        self.search_query = None;
        self.refresh_actions.clear();
        self.charts.clear();
        self.maps.clear();
        self.picker_selections.clear();
        self.share_links.clear();
        self.content_unavailable = None;
        self.scroll_positions.clear();
        self.on_change_actions.clear();
        self.presented_full_screen_cover = None;
        self.presented_popover = None;
        self.menus.clear();
        self.menu_choices.clear();
        self.swipe_actions.clear();
        self.swipe_invocations.clear();
        self.navigation_title = None;
        self.tab_items.clear();
        self.badges.clear();
        self.appear_count = 0;
        self.disappear_actions.clear();
        self.disappear_count = 0;
        self.receive_actions.clear();
        self.receive_count = 0;
        self.environment_objects.clear();
        self.focused_bindings.clear();
        self.keyboard_shortcuts.clear();
        self.shortcut_count = 0;
        self.draggables.clear();
        self.dragging = None;
        self.drop_destinations.clear();
        self.dropped.clear();
        self.file_importers.clear();
        self.imported_files.clear();
        self.file_exporters.clear();
        self.exported_files.clear();
        self.print_jobs.clear();
        self.share_items.clear();
        self.shared_items.clear();
        self.open_url_actions.clear();
        self.opened_urls.clear();
        self.web_auth_sessions.clear();
        self.auth_results.clear();
        self.hover_effects.clear();
        self.hovered_views.clear();
        self.hover_count = 0;
        self.focusable_views.clear();
        self.focused_view = None;
        self.accessibility_hidden.clear();
        self.dynamic_type_size = None;
        self.preferred_color_scheme = None;
        self.status_bar_hidden = false;
        self.navigation_bar_hidden = false;
        self.navigation_bar_back_button_hidden = false;
        self.interactive_dismiss_disabled.clear();
        self.presentation_detents.clear();
        self.selected_detents.clear();
        self.presentation_drag_indicator.clear();
        self.presentation_background.clear();
        self.presentation_corner_radius.clear();
        self.applied_modifiers.clear();
        self.on_hover_actions.clear();
        self.hover_states.clear();
        self.hover_event_count = 0;
        self.tap_gesture_actions.clear();
        self.tap_gesture_count = 0;
        self.long_press_actions.clear();
        self.long_press_count = 0;
        self.gesture_actions.clear();
        self.gesture_count = 0;
        self.simultaneous_gesture_actions.clear();
        self.simultaneous_gesture_count = 0;
        self.high_priority_gesture_actions.clear();
        self.high_priority_gesture_count = 0;
        self.sections.clear();
        self.foreach_items.clear();
        self.toggles.clear();
        self.color_pickers.clear();
        self.secure_fields.clear();
        self.progress_indeterminate.clear();
        self.label_images.clear();
        self.links.clear();
        self.disclosure_groups.clear();
        self.outline_items.clear();
        self.lazy_stacks.clear();
        self.scroll_reader_root = None;
        self.scrolled_to = None;
        self.shapes.clear();
        self.gauges.clear();
        self.grids.clear();
        self.labeled_contents.clear();
        self.timeline_intervals.clear();
        self.timeline_ticks.clear();
        self.timeline_elapsed.clear();
        self.canvases.clear();
        self.async_images.clear();
        self.alerts.clear();
        self.alert_choices.clear();
        self.context_menus.clear();
        self.context_menu_choices.clear();
        self.render_background = CGColor::white();
        // `@State` survives a re-render: a value changed through
        // `set_state` must still be there after `update`.
        // The root is proposed the safe area (or the full
        // screen when it ignores the safe area), chooses its
        // size from that proposal, and is centered in it.
        let id = self.render_node(node, root_frame_for(node))?;
        self.root_view = Some(id);
        self.render_count += 1;
        Ok(id)
    }

    /// Re-render the tree from the current body, e.g. after a state
    /// change. Returns the new root view id.
    pub fn update(&mut self, node: &ViewNode) -> Result<ViewId, SwiftUIError> {
        self.render(node)
    }

    /// Run a button's action and count the UIKit tap.
    pub fn tap_button(&mut self, id: ViewId) -> Result<(), SwiftUIError> {
        let action = self
            .actions
            .get(&id)
            .ok_or(SwiftUIError::NoAction(id.0))?
            .clone();
        if let Some(button) = self.ui.buttons.get_mut(&id) {
            button.press();
        }
        action();
        Ok(())
    }

    /// Follow a navigation link: render its destination into a new
    /// controller and push it on the navigation stack.
    pub fn tap_link(&mut self, id: ViewId) -> Result<(), SwiftUIError> {
        let (nav, dest) = {
            let (nav, dest) = self
                .nav_links
                .get(&id)
                .ok_or(SwiftUIError::NoAction(id.0))?;
            (*nav, dest.clone_for_link())
        };
        let controller = self.ui.create_controller("SwiftUIDestinationController");
        let view = self.render_node(&dest, root_frame_for(&dest))?;
        self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
        self.ui.push_view_controller(nav, controller)?;
        Ok(())
    }

    fn render_node(&mut self, node: &ViewNode, frame: CGRect) -> Result<ViewId, SwiftUIError> {
        match node {
            ViewNode::Text { text, font_size } => {
                let size = self.render_font.unwrap_or(*font_size);
                let id = self.ui.create_label(frame, text, size)?;
                // SwiftUI `Text` wraps by default; an unlimited
                // line count makes the label wrap at its frame
                // width the way the layout measure predicted.
                if let Some(label) = self.ui.labels.get_mut(&id) {
                    label.number_of_lines = 0;
                }
                Ok(id)
            }
            ViewNode::Image {
                name,
                width,
                height,
                ..
            } => {
                let _ = name;
                let frame = CGRect::new(frame.x(), frame.y(), *width, *height);
                let id = self.ui.create_view("UIImageView", frame)?;
                Ok(id)
            }
            ViewNode::Button { title, action } => {
                let id = self.ui.create_button(frame, title)?;
                self.actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::VStack {
                spacing,
                alignment,
                children,
            } => self.render_stack(children, frame, StackAxis::Vertical, *spacing, *alignment),
            ViewNode::HStack {
                spacing,
                alignment,
                children,
            } => self.render_stack(
                children,
                frame,
                StackAxis::Horizontal,
                *spacing,
                *alignment,
            ),
            ViewNode::ZStack { children } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_ZSTACK;
                let layout = layout::layout_zstack_ctx(
                    children,
                    layout::Proposal::new(frame.width(), frame.height()),
                    self.render_font,
                );
                for (child, child_frame) in children.iter().zip(layout.child_frames.iter()) {
                    let child_id = self.render_node(child, *child_frame)?;
                    self.ui.add_subview(id, child_id)?;
                }
                Ok(id)
            }
            ViewNode::List { rows } => {
                let id = self.ui.create_table(frame, vec![rows.clone()])?;
                Ok(id)
            }
            ViewNode::NavigationView { root, title } => {
                let _ = title;
                let controller = self.ui.create_controller("SwiftUIRootController");
                let nav = self.ui.create_navigation_controller(controller)?;
                self.nav_controller = Some(nav);
                let view = self.render_node(root, frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                Ok(view)
            }
            ViewNode::NavigationLink { title, destination } => {
                let id = self.ui.create_button(frame, title)?;
                if let Some(nav) = self.nav_controller {
                    self.nav_links.insert(id, (nav, destination.as_ref().clone_for_link()));
                }
                Ok(id)
            }
            ViewNode::NavigationStack { root, title } => {
                let controller = self.ui.create_controller("SwiftUIStackRootController");
                let nav = self.ui.create_navigation_controller(controller)?;
                self.nav_controller = Some(nav);
                self.stack_paths.insert(nav, vec![title.clone()]);
                let view = self.render_node(root, frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                Ok(view)
            }
            ViewNode::Sheet { content } => {
                let controller = self.ui.create_controller("SwiftUISheetController");
                let view = self.render_node(content, frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                self.presented_sheet = Some((controller, view));
                Ok(view)
            }
            ViewNode::FullScreenCover { content } => {
                let controller =
                    self.ui.create_controller("SwiftUIFullScreenCoverController");
                let view = self.render_node(content, frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                self.presented_full_screen_cover = Some((controller, view));
                Ok(view)
            }
            ViewNode::Popover { content } => {
                let controller = self.ui.create_controller("SwiftUIPopoverController");
                let view = self.render_node(content, frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                self.presented_popover = Some((controller, view));
                Ok(view)
            }
            ViewNode::Menu { label, items } => {
                let id = self.ui.create_button(frame, label)?;
                self.menus.insert(id, items.clone());
                Ok(id)
            }
            ViewNode::SwipeActions {
                actions,
                edge,
                child,
            } => {
                let id = self.render_node(child, frame)?;
                self.swipe_actions.insert(id, (*edge, actions.clone()));
                Ok(id)
            }
            ViewNode::NavigationTitle { title, child } => {
                self.navigation_title = Some(title.clone());
                self.render_node(child, frame)
            }
            ViewNode::TabItem {
                label,
                system_image,
                child,
            } => {
                let id = self.render_node(child, frame)?;
                self.tab_items
                    .insert(id, (label.clone(), system_image.clone()));
                Ok(id)
            }
            ViewNode::Badge { value, child } => {
                let id = self.render_node(child, frame)?;
                self.badges.insert(id, value.clone());
                Ok(id)
            }
            ViewNode::HoverEffect { effect, child } => {
                let id = self.render_node(child, frame)?;
                self.hover_effects.insert(id, *effect);
                Ok(id)
            }
            ViewNode::Focusable { child } => {
                let id = self.render_node(child, frame)?;
                self.focusable_views.push(id);
                Ok(id)
            }
            ViewNode::AccessibilityHidden { hidden, child } => {
                let id = self.render_node(child, frame)?;
                self.accessibility_hidden.insert(id, *hidden);
                Ok(id)
            }
            ViewNode::DynamicTypeSize { size, child } => {
                self.dynamic_type_size = Some(*size);
                self.environment
                    .set("sizeCategory", size.environment_value());
                self.render_node(child, frame)
            }
            ViewNode::PreferredColorScheme { scheme, child } => {
                self.preferred_color_scheme = Some(*scheme);
                self.environment
                    .set("colorScheme", scheme.environment_value());
                self.render_node(child, frame)
            }
            ViewNode::StatusBarHidden { hidden, child } => {
                self.status_bar_hidden = *hidden;
                self.render_node(child, frame)
            }
            ViewNode::NavigationBarHidden { hidden, child } => {
                self.navigation_bar_hidden = *hidden;
                self.render_node(child, frame)
            }
            ViewNode::NavigationBarBackButtonHidden { hidden, child } => {
                self.navigation_bar_back_button_hidden = *hidden;
                self.render_node(child, frame)
            }
            ViewNode::InteractiveDismissDisabled { disabled, child } => {
                let id = self.render_node(child, frame)?;
                self.interactive_dismiss_disabled.insert(id, *disabled);
                Ok(id)
            }
            ViewNode::PresentationDetents { detents, child } => {
                let id = self.render_node(child, frame)?;
                self.presentation_detents.insert(id, detents.clone());
                Ok(id)
            }
            ViewNode::PresentationDragIndicator { visible, child } => {
                let id = self.render_node(child, frame)?;
                self.presentation_drag_indicator.insert(id, *visible);
                Ok(id)
            }
            ViewNode::PresentationBackground { color, child } => {
                let id = self.render_node(child, frame)?;
                self.presentation_background.insert(id, *color);
                Ok(id)
            }
            ViewNode::PresentationCornerRadius { radius, child } => {
                let id = self.render_node(child, frame)?;
                self.presentation_corner_radius.insert(id, *radius);
                Ok(id)
            }
            ViewNode::OnHover { child, action } => {
                let id = self.render_node(child, frame)?;
                self.on_hover_actions.insert(id, action.clone());
                self.hover_states.insert(id, false);
                Ok(id)
            }
            ViewNode::OnTapGesture { child, action } => {
                let id = self.render_node(child, frame)?;
                self.tap_gesture_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::OnLongPressGesture {
                child,
                minimum_duration,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.long_press_actions
                    .insert(id, (*minimum_duration, action.clone()));
                Ok(id)
            }
            ViewNode::Gesture {
                kind,
                child,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.gesture_actions.insert(id, (*kind, action.clone()));
                Ok(id)
            }
            ViewNode::SimultaneousGesture { child, action } => {
                let id = self.render_node(child, frame)?;
                self.simultaneous_gesture_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::HighPriorityGesture { child, action } => {
                let id = self.render_node(child, frame)?;
                self.high_priority_gesture_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::TabView { tabs } => {
                let container = self.ui.create_view("UIView", frame)?;
                let mut controllers = Vec::new();
                for (name, node) in tabs {
                    let controller =
                        self.ui.create_controller(&format!("SwiftUITabController:{name}"));
                    // Tab content is placed like a root inside
                    // the container: measured against the
                    // container size and centered in it.
                    let size = layout::measure_ctx(
                        node,
                        layout::Proposal::new(frame.width(), frame.height()),
                        self.render_font,
                    );
                    let local = CGRect::new(
                        (frame.width() - size.width) / 2.0,
                        (frame.height() - size.height) / 2.0,
                        size.width,
                        size.height,
                    );
                    let view = self.render_node(node, local)?;
                    self.ui.controllers.get_mut(&controller).unwrap().load_view(view);
                    self.ui.add_subview(container, view)?;
                    controllers.push(controller);
                }
                let tab = self.ui.create_tab_bar_controller(controllers)?;
                self.tab_view = Some(tab);
                Ok(container)
            }
            ViewNode::ScrollView {
                content,
                content_size,
            } => {
                // Content lives at the scroll view's origin at
                // its full content size; the scroll view frame
                // is the viewport.
                let content_frame =
                    CGRect::new(0.0, 0.0, content_size.width, content_size.height);
                let content_view = self.render_node(content, content_frame)?;
                let id = self.ui.create_scroll_view(frame, *content_size)?;
                self.ui.add_subview(id, content_view)?;
                Ok(id)
            }
            ViewNode::LazyVGrid {
                columns,
                items,
                item_size,
            } => {
                // The flow layout wraps rows at the screen width;
                // `columns` is the target count, the layout derives
                // the real per-row count from the item width.
                let _ = columns;
                let id = self.ui.create_collection_view(
                    frame,
                    vec![items.clone()],
                    *item_size,
                    8.0,
                )?;
                Ok(id)
            }
            ViewNode::Environment { key, value, child } => {
                self.environment.set(key, value);
                self.render_node(child, frame)
            }
            ViewNode::GeometryReader { size, child } => {
                // The reader takes the offered size; the child
                // is proposed that size, chooses its own, and
                // sits at the reader's top-leading corner. The
                // wrapper view carries the reader's frame so
                // rendered geometry matches the measured size.
                let id = self.ui.create_view("UIView", frame)?;
                let child_size = layout::measure_ctx(
                    child,
                    layout::Proposal::new(size.width, size.height),
                    self.render_font,
                );
                let child_frame =
                    CGRect::new(0.0, 0.0, child_size.width, child_size.height);
                let child_id = self.render_node(child, child_frame)?;
                self.ui.add_subview(id, child_id)?;
                self.geometry_sizes.insert(id, *size);
                Ok(id)
            }
            ViewNode::PreferenceKey { key, value, child } => {
                self.preferences.insert(key.clone(), value.clone());
                self.render_node(child, frame)
            }
            ViewNode::MatchedGeometryEffect {
                id,
                namespace,
                child,
            } => {
                let view = self.render_node(child, frame)?;
                self.matched_geometry
                    .push((id.clone(), namespace.clone(), view));
                Ok(view)
            }
            ViewNode::TextField {
                placeholder,
                text,
                focus_key,
            } => {
                let id = self.ui.create_text_field(frame, placeholder)?;
                if !text.is_empty() {
                    self.ui.text_fields.get_mut(&id).unwrap().set_text(text);
                }
                if focus_key
                    .as_ref()
                    .is_some_and(|k| self.focused_field.as_ref() == Some(k))
                {
                    self.ui.become_first_responder(id)?;
                }
                Ok(id)
            }
            ViewNode::Toolbar { items, child } => {
                self.toolbar_items.extend(items.iter().cloned());
                self.render_node(child, frame)
            }
            ViewNode::ConfirmationDialog {
                title,
                buttons,
                child,
            } => {
                self.dialogs
                    .push((title.clone(), buttons.clone()));
                self.render_node(child, frame)
            }
            ViewNode::Searchable { query, child } => {
                self.search_query = Some(query.clone());
                self.render_node(child, frame)
            }
            ViewNode::Refreshable { child, action } => {
                let id = self.render_node(child, frame)?;
                self.refresh_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::Chart { marks } => {
                let id = self.ui.create_view("ChartView", frame)?;
                self.charts.insert(id, marks.clone());
                Ok(id)
            }
            ViewNode::Map {
                region,
                annotations,
                shows_user_location,
            } => {
                let id = self.ui.create_view("MKMapView", frame)?;
                self.maps.insert(
                    id,
                    (*region, annotations.clone(), *shows_user_location),
                );
                Ok(id)
            }
            ViewNode::PhotosPicker { title, selection } => {
                let id = self.ui.create_button(frame, title)?;
                self.picker_selections.insert(id, selection.clone());
                Ok(id)
            }
            ViewNode::ShareLink { item, preview } => {
                let id = self.ui.create_button(frame, "Share")?;
                self.share_links
                    .insert(id, (item.clone(), preview.clone()));
                Ok(id)
            }
            ViewNode::ContentUnavailable { title, description } => {
                let id = self.ui.create_view("ContentUnavailableView", frame)?;
                let label_frame = CGRect::new(0.0, 0.0, frame.width(), frame.height());
                let label = self.ui.create_label(label_frame, title, 17.0)?;
                self.ui.add_subview(id, label)?;
                self.content_unavailable = Some((title.clone(), description.clone()));
                Ok(id)
            }
            ViewNode::ScrollPosition { position, child } => {
                let content_size =
                    CGSize::new(frame.width(), frame.height() * 2.0);
                let child_frame =
                    CGRect::new(0.0, 0.0, content_size.width, content_size.height);
                let child_view = self.render_node(child, child_frame)?;
                let id = self.ui.create_scroll_view(frame, content_size)?;
                self.ui.add_subview(id, child_view)?;
                self.ui
                    .set_content_offset(id, CGPoint::new(0.0, *position))?;
                self.scroll_positions.insert(id, *position);
                Ok(id)
            }
            ViewNode::OnChange { child, action } => {
                let id = self.render_node(child, frame)?;
                self.on_change_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::Task { child, action } => {
                action();
                self.task_runs += 1;
                self.render_node(child, frame)
            }
            ViewNode::OnAppear { child, action } => {
                action();
                self.appear_count += 1;
                self.render_node(child, frame)
            }
            ViewNode::OnDisappear { child, action } => {
                let id = self.render_node(child, frame)?;
                self.disappear_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::OnReceive { child, action } => {
                let id = self.render_node(child, frame)?;
                self.receive_actions.insert(id, action.clone());
                Ok(id)
            }
            ViewNode::EnvironmentObject { key, value, child } => {
                self.environment.set(key, value);
                self.environment_objects
                    .insert(key.clone(), value.clone());
                self.render_node(child, frame)
            }
            ViewNode::Focused { focus_key, child } => {
                let id = self.render_node(child, frame)?;
                self.focused_bindings.insert(id, focus_key.clone());
                Ok(id)
            }
            ViewNode::KeyboardShortcut {
                key,
                modifiers,
                child,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.keyboard_shortcuts
                    .insert(id, (key.clone(), modifiers.clone(), action.clone()));
                Ok(id)
            }
            ViewNode::Draggable { payload, child } => {
                let id = self.render_node(child, frame)?;
                self.draggables.insert(id, payload.clone());
                Ok(id)
            }
            ViewNode::DropDestination {
                accepted_types,
                child,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.drop_destinations
                    .insert(id, (accepted_types.clone(), action.clone()));
                Ok(id)
            }
            ViewNode::FileImporter {
                allowed_types,
                child,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.file_importers
                    .insert(id, (allowed_types.clone(), action.clone()));
                Ok(id)
            }
            ViewNode::FileExporter {
                document,
                child,
                action,
            } => {
                let id = self.render_node(child, frame)?;
                self.file_exporters
                    .insert(id, (document.clone(), action.clone()));
                Ok(id)
            }
            ViewNode::Print { child } => {
                let id = self.render_node(child, frame)?;
                self.print_jobs.push(id);
                Ok(id)
            }
            ViewNode::Share { item, child } => {
                let id = self.render_node(child, frame)?;
                self.share_items.insert(id, item.clone());
                Ok(id)
            }
            ViewNode::OpenURL { url, child } => {
                let id = self.render_node(child, frame)?;
                self.open_url_actions.insert(id, url.clone());
                Ok(id)
            }
            ViewNode::WebAuthenticationSession {
                url,
                callback_scheme,
                child,
            } => {
                let id = self.render_node(child, frame)?;
                self.web_auth_sessions
                    .insert(id, (url.clone(), callback_scheme.clone()));
                Ok(id)
            }
            ViewNode::Form { children } => {
                self.render_stack(children, frame, StackAxis::Vertical, Some(0.0), StackAlignment::Center)
            }
            ViewNode::Group { children } => {
                self.render_stack(children, frame, StackAxis::Vertical, Some(8.0), StackAlignment::Center)
            }
            ViewNode::Section {
                header,
                footer,
                children,
            } => {
                self.sections
                    .push((header.clone(), footer.clone()));
                self.render_stack(children, frame, StackAxis::Vertical, Some(0.0), StackAlignment::Center)
            }
            ViewNode::ForEach { items, content } => {
                self.foreach_items = items.clone();
                let built: Vec<ViewNode> =
                    items.iter().map(|item| content(item)).collect();
                self.render_stack(&built, frame, StackAxis::Vertical, Some(8.0), StackAlignment::Center)
            }
            ViewNode::Divider => {
                let thin = CGRect::new(frame.x(), frame.y(), frame.width(), 1.0);
                let id = self.ui.create_view("UIView", thin)?;
                let view = self.ui.view_mut(id)?;
                view.tag = TAG_DIVIDER;
                // Black at 10% over the inherited background,
                // not a fixed gray: the separator tracks the
                // surface it sits on.
                view.background_color = Some(layout::divider_color(self.render_background));
                Ok(id)
            }
            ViewNode::Toggle { label, is_on } => {
                let id = self.ui.create_switch(*is_on)?;
                self.ui.set_frame(id, frame)?;
                self.toggles.insert(id, label.clone());
                Ok(id)
            }
            ViewNode::Slider {
                minimum,
                maximum,
                value,
            } => {
                let id = self.ui.create_slider(*minimum, *maximum, *value)?;
                self.ui.set_frame(id, frame)?;
                Ok(id)
            }
            ViewNode::Stepper {
                minimum,
                maximum,
                step,
                value,
            } => {
                let id = self
                    .ui
                    .create_stepper(*minimum, *maximum, *step, false, *value)?;
                self.ui.set_frame(id, frame)?;
                // The label inherits the background around it:
                // the stepper paints no box of its own behind
                // its label, so on a colored surface the label
                // shows that surface.
                self.ui.view_mut(id)?.background_color = Some(self.render_background);
                Ok(id)
            }
            ViewNode::Picker {
                components,
                selected,
            } => {
                let id = self.ui.create_picker(components.clone())?;
                self.ui.set_frame(id, frame)?;
                let mut labels = Vec::new();
                for (component, row) in selected.iter().enumerate() {
                    self.ui.select_picker_row(id, *row as i32, component)?;
                    if let Some(name) = components
                        .get(component)
                        .and_then(|rows| rows.get(*row))
                    {
                        labels.push(name.clone());
                    }
                }
                self.picker_selections.insert(id, labels);
                Ok(id)
            }
            ViewNode::DatePicker { mode, date } => {
                let id = self
                    .ui
                    .create_date_picker(*mode, *date, None, None)?;
                self.ui.set_frame(id, frame)?;
                Ok(id)
            }
            ViewNode::ColorPicker { color } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.color_pickers.insert(id, *color);
                Ok(id)
            }
            ViewNode::SecureField {
                placeholder,
                text,
            } => {
                let id = self.ui.create_text_field(frame, placeholder)?;
                if let Some(field) = self.ui.text_fields.get_mut(&id) {
                    field.text = text.clone();
                }
                self.secure_fields.push(id);
                Ok(id)
            }
            ViewNode::TextEditor { text } => {
                let id = self.ui.create_text_view(text, true)?;
                self.ui.set_frame(id, frame)?;
                Ok(id)
            }
            ViewNode::ProgressView { progress } => {
                let id = self.ui.create_progress_view(progress.unwrap_or(0.0))?;
                self.ui.set_frame(id, frame)?;
                self.progress_indeterminate
                    .insert(id, progress.is_none());
                Ok(id)
            }
            ViewNode::Label {
                title,
                system_image,
            } => {
                let id = self.ui.create_label(frame, title, 17.0)?;
                self.label_images.insert(id, system_image.clone());
                Ok(id)
            }
            ViewNode::Link { title, url } => {
                let id = self.ui.create_button(frame, title)?;
                self.links.insert(id, url.clone());
                Ok(id)
            }
            ViewNode::DisclosureGroup {
                label,
                is_expanded,
                children,
            } => {
                let id = self.ui.create_button(frame, label)?;
                self.disclosure_groups
                    .insert(id, (label.clone(), *is_expanded));
                if *is_expanded {
                    let child_frame =
                        CGRect::new(0.0, 0.0, frame.width(), frame.height());
                    for child in children {
                        let child_id = self.render_node(child, child_frame)?;
                        self.ui.add_subview(id, child_id)?;
                    }
                }
                Ok(id)
            }
            ViewNode::OutlineGroup { items } => {
                self.outline_items = items.clone();
                let mut rows = Vec::new();
                for (parent, children) in items {
                    rows.push(parent.clone());
                    for child in children {
                        rows.push(format!("  {child}"));
                    }
                }
                let id = self.ui.create_table(frame, vec![rows])?;
                Ok(id)
            }
            ViewNode::LazyVStack { spacing, children } => {
                let id = self.render_stack(children, frame, StackAxis::Vertical, *spacing, StackAlignment::Center)?;
                self.lazy_stacks.push(id);
                Ok(id)
            }
            ViewNode::LazyHStack { spacing, children } => {
                let id =
                    self.render_stack(children, frame, StackAxis::Horizontal, *spacing, StackAlignment::Center)?;
                self.lazy_stacks.push(id);
                Ok(id)
            }
            ViewNode::LazyHGrid {
                rows,
                items,
                item_size,
            } => {
                let _ = rows;
                let id = self.ui.create_collection_view(
                    frame,
                    vec![items.clone()],
                    *item_size,
                    8.0,
                )?;
                Ok(id)
            }
            ViewNode::ScrollViewReader { child } => {
                let id = self.render_node(child, frame)?;
                self.scroll_reader_root = Some(id);
                Ok(id)
            }
            ViewNode::Rectangle => {
                let id = self.ui.create_view("UIView", frame)?;
                self.shapes.insert(id, "rectangle".to_string());
                Ok(id)
            }
            ViewNode::Circle => {
                let id = self.ui.create_view("UIView", frame)?;
                self.shapes.insert(id, "circle".to_string());
                Ok(id)
            }
            ViewNode::Ellipse => {
                let id = self.ui.create_view("UIView", frame)?;
                self.shapes.insert(id, "ellipse".to_string());
                Ok(id)
            }
            ViewNode::Capsule => {
                let id = self.ui.create_view("UIView", frame)?;
                self.shapes.insert(id, "capsule".to_string());
                Ok(id)
            }
            ViewNode::RoundedRectangle { radius } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.layer.corner_radius = radius.max(0.0);
                self.shapes.insert(id, "roundedRectangle".to_string());
                Ok(id)
            }
            ViewNode::Gauge {
                label,
                value,
                min,
                max,
            } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.gauges
                    .insert(id, (label.clone(), *value, *min, *max));
                Ok(id)
            }
            ViewNode::Grid { rows } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_GRID;
                let row_count = rows.len();
                let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                self.grids.insert(id, (row_count, col_count));
                let layout = layout::layout_grid_ctx(
                    rows,
                    layout::Proposal::new(frame.width(), frame.height()),
                    self.render_font,
                );
                for (row, frames) in rows.iter().zip(layout.cell_frames.iter()) {
                    for (cell, cell_frame) in row.iter().zip(frames.iter()) {
                        let child_id = self.render_node(cell, *cell_frame)?;
                        self.ui.add_subview(id, child_id)?;
                    }
                }
                Ok(id)
            }
            ViewNode::LabeledContent { label, content } => {
                let id = self
                    .render_stack(&[ViewNode::text(label), (**content).clone_for_link()], frame, StackAxis::Horizontal, Some(8.0), StackAlignment::Center)?;
                self.labeled_contents.insert(id, label.clone());
                Ok(id)
            }
            ViewNode::ControlGroup { children } => {
                self.render_stack(children, frame, StackAxis::Horizontal, Some(0.0), StackAlignment::Center)
            }
            ViewNode::TimelineView {
                interval_ms,
                child,
            } => {
                let id = self.render_node(child, frame)?;
                self.timeline_intervals.insert(id, *interval_ms);
                self.timeline_ticks.entry(id).or_insert(0);
                self.timeline_elapsed.entry(id).or_insert(0);
                Ok(id)
            }
            ViewNode::Canvas { width, height } => {
                let sized = CGRect::new(frame.x(), frame.y(), *width, *height);
                let id = self.ui.create_view("UIView", sized)?;
                self.canvases.insert(id, (*width, *height));
                Ok(id)
            }
            ViewNode::AsyncImage { url, placeholder } => {
                let _ = placeholder;
                let id = self.ui.create_view("UIImageView", frame)?;
                self.async_images
                    .insert(id, (url.clone(), false));
                Ok(id)
            }
            ViewNode::EmptyView => {
                // `create_view` rejects a zero-size frame, so
                // create at the smallest accepted size, then
                // restore the laid-out frame: an empty view
                // occupies no space in its stack, and the 1x1
                // placeholder would overlap the next neighbor.
                let tiny = CGRect::new(frame.x(), frame.y(), 1.0, 1.0);
                let id = self.ui.create_view("UIView", tiny)?;
                self.ui.view_mut(id)?.frame = frame;
                Ok(id)
            }
            ViewNode::ColorView { color } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_COLOR;
                self.ui.view_mut(id)?.background_color = Some(color.clone());
                Ok(id)
            }
            ViewNode::Alert {
                title,
                message,
                buttons,
            } => {
                let controller = self.ui.create_controller("SwiftUIAlertController");
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.controllers.get_mut(&controller).unwrap().load_view(id);
                self.alerts
                    .insert(id, (title.clone(), message.clone(), buttons.clone()));
                Ok(id)
            }
            ViewNode::ContextMenu { items, child } => {
                let id = self.render_node(child, frame)?;
                self.context_menus.insert(id, items.clone());
                Ok(id)
            }
            ViewNode::StateView { key, value, child } => {
                self.state_values
                    .entry(key.clone())
                    .or_insert_with(|| value.clone());
                self.render_node(child, frame)
            }
            ViewNode::Spacer => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_SPACER;
                Ok(id)
            }
            ViewNode::Modified { child, modifier } => {
                self.render_modified(child, modifier, frame)
            }
        }
    }

    fn render_stack(
        &mut self,
        children: &[ViewNode],
        frame: CGRect,
        axis: StackAxis,
        spacing: Option<f32>,
        alignment: StackAlignment,
    ) -> Result<ViewId, SwiftUIError> {
        let gaps = stack_gaps(children, axis, spacing);
        let stack = self.ui.create_stack_view(
            frame,
            axis,
            spacing.unwrap_or(DEFAULT_STACK_SPACING),
        )?;
        // SwiftUI placement is final: tag the stack so the
        // UIKit layout pass leaves these frames alone.
        self.ui.view_mut(stack)?.tag = uikit::SWIFTUI_MANAGED_STACK_TAG;
        let layout = layout::layout_stack_ctx(
            children,
            matches!(axis, StackAxis::Vertical),
            &gaps,
            alignment,
            layout::Proposal::new(frame.width(), frame.height()),
            self.render_font,
        );
        let mut child_ids = Vec::with_capacity(children.len());
        for (child, child_frame) in children.iter().zip(layout.child_frames.iter()) {
            let child_id = self.render_node(child, *child_frame)?;
            self.ui.add_arranged_subview(stack, child_id)?;
            child_ids.push(child_id);
        }
        // Record each pair's gap as the custom spacing after
        // its first child, but only where the gap differs
        // from the stack's uniform spacing: a pair with no
        // recorded gap falls back to the uniform spacing in
        // layout, which is also what a missing or mismatched
        // per-pair gap list degrades to (the zip stops at
        // the shorter side). Each child stays one arranged
        // subview: a child stack is never flattened into
        // this stack, so it keeps its own spacing.
        let uniform = spacing.unwrap_or(DEFAULT_STACK_SPACING);
        for (child_id, gap) in child_ids.iter().zip(gaps.iter()) {
            if *gap != uniform {
                self.ui.set_custom_spacing(stack, *child_id, *gap)?;
            }
        }
        Ok(stack)
    }

    /// Render a `Modified` node. Layout modifiers (`Padding`,
    /// `Frame`, `Offset`, `Position`, `Font`) change how the
    /// child is measured and placed; the rest render the
    /// child in place and apply to the rendered view.
    fn render_modified(
        &mut self,
        child: &ViewNode,
        modifier: &Modifier,
        frame: CGRect,
    ) -> Result<ViewId, SwiftUIError> {
        match modifier {
            Modifier::Padding(amount) => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_PADDING;
                let inner = CGRect::new(
                    *amount,
                    *amount,
                    (frame.width() - 2.0 * amount).max(0.0),
                    (frame.height() - 2.0 * amount).max(0.0),
                );
                let child_id = self.render_node(child, inner)?;
                self.ui.add_subview(id, child_id)?;
                self.record_modifier(id, modifier);
                Ok(id)
            }
            Modifier::Frame { alignment, .. } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_FRAME;
                let child_frame = layout::frame_child_frame(
                    child,
                    CGSize::new(frame.width(), frame.height()),
                    *alignment,
                    self.render_font,
                );
                let child_id = self.render_node(child, child_frame)?;
                self.ui.add_subview(id, child_id)?;
                self.record_modifier(id, modifier);
                Ok(id)
            }
            Modifier::Offset { x, y } => {
                let shifted = CGRect::new(
                    frame.x() + x,
                    frame.y() + y,
                    frame.width(),
                    frame.height(),
                );
                let id = self.render_node(child, shifted)?;
                self.record_modifier(id, modifier);
                Ok(id)
            }
            Modifier::Position { x, y } => {
                let id = self.ui.create_view("UIView", frame)?;
                self.ui.view_mut(id)?.tag = TAG_POSITION;
                let size = layout::measure_ctx(
                    child,
                    layout::Proposal::new(frame.width(), frame.height()),
                    self.render_font,
                );
                // The point is in parent coordinates; the
                // child's center lands on it.
                let child_frame = CGRect::new(
                    x - frame.x() - size.width / 2.0,
                    y - frame.y() - size.height / 2.0,
                    size.width,
                    size.height,
                );
                let child_id = self.render_node(child, child_frame)?;
                self.ui.add_subview(id, child_id)?;
                self.record_modifier(id, modifier);
                Ok(id)
            }
            Modifier::Font(size) => {
                let previous = self.render_font.replace(*size);
                let rendered = self.render_node(child, frame);
                self.render_font = previous;
                let id = rendered?;
                self.apply_modifier(id, modifier)?;
                Ok(id)
            }
            Modifier::Background(color) => {
                // The subtree paints against this background:
                // dividers and stepper labels inside inherit
                // it while they render.
                let previous = std::mem::replace(&mut self.render_background, *color);
                let rendered = self.render_node(child, frame);
                self.render_background = previous;
                let id = rendered?;
                self.apply_modifier(id, modifier)?;
                Ok(id)
            }
            _ => {
                let id = self.render_node(child, frame)?;
                self.apply_modifier(id, modifier)?;
                Ok(id)
            }
        }
    }

    /// Every label view id in the subtree rooted at `id`,
    /// including `id` itself.
    fn label_subtree(&self, id: ViewId) -> Vec<ViewId> {
        let mut labels = Vec::new();
        let mut stack = vec![id];
        while let Some(current) = stack.pop() {
            if self.ui.labels.contains_key(&current) {
                labels.push(current);
            }
            if let Ok(view) = self.ui.view(current) {
                stack.extend(view.subviews.iter().copied());
            }
        }
        labels
    }

    fn record_modifier(&mut self, id: ViewId, modifier: &Modifier) {
        self.applied_modifiers
            .entry(id)
            .or_default()
            .push(modifier.clone());
    }

    fn apply_modifier(&mut self, id: ViewId, modifier: &Modifier) -> Result<(), SwiftUIError> {
        self.applied_modifiers
            .entry(id)
            .or_default()
            .push(modifier.clone());
        match modifier {
            Modifier::Background(color) => {
                self.ui.view_mut(id)?.background_color = Some(color.clone());
            }
            Modifier::ForegroundColor(color) => {
                // Applies to every label in the subtree: a
                // layout wrapper (padding, frame) between the
                // modifier and its text must not swallow it.
                for label_id in self.label_subtree(id) {
                    if let Some(label) = self.ui.labels.get_mut(&label_id) {
                        label.text_color = color.clone();
                    }
                }
            }
            Modifier::Font(size) => {
                for label_id in self.label_subtree(id) {
                    if let Some(label) = self.ui.labels.get_mut(&label_id) {
                        label.font = coregraphics::CGFont::test_font(*size);
                    }
                }
            }
            // Layout modifiers are handled by `render_modified`
            // (they change measurement and placement); reaching
            // `apply_modifier` with one only records it.
            Modifier::Padding(_)
            | Modifier::Frame { .. }
            | Modifier::Offset { .. }
            | Modifier::Position { .. } => {}
            Modifier::RotationEffect(degrees) => {
                let radians = degrees.to_radians();
                let (cos, sin) = (radians.cos(), radians.sin());
                self.ui.view_mut(id)?.layer.transform = [
                    cos, sin, 0.0, 0.0, -sin, cos, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0,
                ];
            }
            Modifier::ScaleEffect(scale) => {
                self.ui.view_mut(id)?.layer.transform = [
                    *scale, 0.0, 0.0, 0.0, 0.0, *scale, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0,
                ];
            }
            Modifier::Opacity(opacity) => {
                self.ui.view_mut(id)?.alpha = opacity.clamp(0.0, 1.0);
            }
            Modifier::Border { color, width } => {
                let view = self.ui.view_mut(id)?;
                view.border_color = Some(color.clone());
                view.border_width = width.max(0.0);
            }
            Modifier::CornerRadius(radius) => {
                self.ui.view_mut(id)?.layer.corner_radius = radius.max(0.0);
            }
            Modifier::AllowsHitTesting(allowed) => {
                self.ui.view_mut(id)?.user_interaction_enabled = *allowed;
            }
            Modifier::Blur(_)
            | Modifier::Shadow { .. }
            | Modifier::Brightness(_)
            | Modifier::Contrast(_)
            | Modifier::Saturation(_)
            | Modifier::HueRotation(_)
            | Modifier::Grayscale(_)
            | Modifier::ColorMultiply(_)
            | Modifier::BlendMode(_)
            | Modifier::Mask(_)
            | Modifier::Transition(_)
            | Modifier::Animation(_)
            | Modifier::Clipped(_)
            | Modifier::ClipShape(_)
            | Modifier::ContentShape(_)
            | Modifier::Disabled(_)
            | Modifier::Overlay(_)
            | Modifier::FontWeight(_)
            | Modifier::LineLimit(_)
            | Modifier::MultilineTextAlignment(_)
            | Modifier::ForegroundStyle(_)
            | Modifier::Tint(_)
            | Modifier::IgnoresSafeArea(_)
            | Modifier::ScrollDisabled(_)
            | Modifier::TextSelection(_)
            | Modifier::Kerning(_)
            | Modifier::Bold(_)
            | Modifier::Italic(_)
            | Modifier::Underline(_)
            | Modifier::Strikethrough(_) => {
                // Recorded in `applied_modifiers` above; the
                // UIKit view has no field for these, so there is
                // nothing else to change.
            }
        }
        Ok(())
    }
}

/// ViewNode needs a clone for navigation links, which store the
/// destination for a later tap. Actions are `Rc`, so this is cheap.
impl ViewNode {
    fn clone_for_link(&self) -> ViewNode {
        match self {
            ViewNode::Text { text, font_size } => ViewNode::Text {
                text: text.clone(),
                font_size: *font_size,
            },
            ViewNode::Image {
                name,
                width,
                height,
                system,
            } => ViewNode::Image {
                name: name.clone(),
                width: *width,
                height: *height,
                system: *system,
            },
            ViewNode::Button { title, action } => ViewNode::Button {
                title: title.clone(),
                action: action.clone(),
            },
            ViewNode::VStack { spacing, alignment, children } => ViewNode::VStack {
                spacing: *spacing,
                alignment: *alignment,
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::HStack { spacing, alignment, children } => ViewNode::HStack {
                spacing: *spacing,
                alignment: *alignment,
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::ZStack { children } => ViewNode::ZStack {
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::List { rows } => ViewNode::List {
                rows: rows.clone(),
            },
            ViewNode::NavigationView { root, title } => ViewNode::NavigationView {
                root: Box::new(root.clone_for_link()),
                title: title.clone(),
            },
            ViewNode::NavigationLink { title, destination } => ViewNode::NavigationLink {
                title: title.clone(),
                destination: Box::new(destination.clone_for_link()),
            },
            ViewNode::NavigationStack { root, title } => ViewNode::NavigationStack {
                root: Box::new(root.clone_for_link()),
                title: title.clone(),
            },
            ViewNode::Sheet { content } => ViewNode::Sheet {
                content: Box::new(content.clone_for_link()),
            },
            ViewNode::FullScreenCover { content } => ViewNode::FullScreenCover {
                content: Box::new(content.clone_for_link()),
            },
            ViewNode::Popover { content } => ViewNode::Popover {
                content: Box::new(content.clone_for_link()),
            },
            ViewNode::Menu { label, items } => ViewNode::Menu {
                label: label.clone(),
                items: items.clone(),
            },
            ViewNode::SwipeActions {
                actions,
                edge,
                child,
            } => ViewNode::SwipeActions {
                actions: actions.clone(),
                edge: *edge,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::NavigationTitle { title, child } => ViewNode::NavigationTitle {
                title: title.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::TabItem {
                label,
                system_image,
                child,
            } => ViewNode::TabItem {
                label: label.clone(),
                system_image: system_image.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Badge { value, child } => ViewNode::Badge {
                value: value.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::HoverEffect { effect, child } => ViewNode::HoverEffect {
                effect: *effect,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Focusable { child } => ViewNode::Focusable {
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::AccessibilityHidden { hidden, child } => ViewNode::AccessibilityHidden {
                hidden: *hidden,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::DynamicTypeSize { size, child } => ViewNode::DynamicTypeSize {
                size: *size,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::PreferredColorScheme { scheme, child } => ViewNode::PreferredColorScheme {
                scheme: *scheme,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::StatusBarHidden { hidden, child } => ViewNode::StatusBarHidden {
                hidden: *hidden,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::NavigationBarHidden { hidden, child } => ViewNode::NavigationBarHidden {
                hidden: *hidden,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::NavigationBarBackButtonHidden { hidden, child } => {
                ViewNode::NavigationBarBackButtonHidden {
                    hidden: *hidden,
                    child: Box::new(child.clone_for_link()),
                }
            }
            ViewNode::InteractiveDismissDisabled { disabled, child } => {
                ViewNode::InteractiveDismissDisabled {
                    disabled: *disabled,
                    child: Box::new(child.clone_for_link()),
                }
            }
            ViewNode::PresentationDetents { detents, child } => ViewNode::PresentationDetents {
                detents: detents.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::PresentationDragIndicator { visible, child } => {
                ViewNode::PresentationDragIndicator {
                    visible: *visible,
                    child: Box::new(child.clone_for_link()),
                }
            }
            ViewNode::PresentationBackground { color, child } => ViewNode::PresentationBackground {
                color: *color,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::PresentationCornerRadius { radius, child } => {
                ViewNode::PresentationCornerRadius {
                    radius: *radius,
                    child: Box::new(child.clone_for_link()),
                }
            }
            ViewNode::OnHover { child, action } => ViewNode::OnHover {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::OnTapGesture { child, action } => ViewNode::OnTapGesture {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::OnLongPressGesture {
                child,
                minimum_duration,
                action,
            } => ViewNode::OnLongPressGesture {
                child: Box::new(child.clone_for_link()),
                minimum_duration: *minimum_duration,
                action: action.clone(),
            },
            ViewNode::Gesture {
                kind,
                child,
                action,
            } => ViewNode::Gesture {
                kind: *kind,
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::SimultaneousGesture { child, action } => ViewNode::SimultaneousGesture {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::HighPriorityGesture { child, action } => ViewNode::HighPriorityGesture {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::TabView { tabs } => ViewNode::TabView {
                tabs: tabs
                    .iter()
                    .map(|(name, node)| (name.clone(), node.clone_for_link()))
                    .collect(),
            },
            ViewNode::ScrollView {
                content,
                content_size,
            } => ViewNode::ScrollView {
                content: Box::new(content.clone_for_link()),
                content_size: *content_size,
            },
            ViewNode::LazyVGrid {
                columns,
                items,
                item_size,
            } => ViewNode::LazyVGrid {
                columns: *columns,
                items: items.clone(),
                item_size: *item_size,
            },
            ViewNode::Environment { key, value, child } => ViewNode::Environment {
                key: key.clone(),
                value: value.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::GeometryReader { size, child } => ViewNode::GeometryReader {
                size: *size,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::PreferenceKey { key, value, child } => ViewNode::PreferenceKey {
                key: key.clone(),
                value: value.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::MatchedGeometryEffect {
                id,
                namespace,
                child,
            } => ViewNode::MatchedGeometryEffect {
                id: id.clone(),
                namespace: namespace.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::TextField {
                placeholder,
                text,
                focus_key,
            } => ViewNode::TextField {
                placeholder: placeholder.clone(),
                text: text.clone(),
                focus_key: focus_key.clone(),
            },
            ViewNode::Toolbar { items, child } => ViewNode::Toolbar {
                items: items.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::ConfirmationDialog {
                title,
                buttons,
                child,
            } => ViewNode::ConfirmationDialog {
                title: title.clone(),
                buttons: buttons.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Searchable { query, child } => ViewNode::Searchable {
                query: query.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Refreshable { child, action } => ViewNode::Refreshable {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::Chart { marks } => ViewNode::Chart {
                marks: marks.clone(),
            },
            ViewNode::Map {
                region,
                annotations,
                shows_user_location,
            } => ViewNode::Map {
                region: *region,
                annotations: annotations.clone(),
                shows_user_location: *shows_user_location,
            },
            ViewNode::PhotosPicker { title, selection } => ViewNode::PhotosPicker {
                title: title.clone(),
                selection: selection.clone(),
            },
            ViewNode::ShareLink { item, preview } => ViewNode::ShareLink {
                item: item.clone(),
                preview: preview.clone(),
            },
            ViewNode::ContentUnavailable { title, description } => {
                ViewNode::ContentUnavailable {
                    title: title.clone(),
                    description: description.clone(),
                }
            }
            ViewNode::ScrollPosition { position, child } => ViewNode::ScrollPosition {
                position: *position,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::OnChange { child, action } => ViewNode::OnChange {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::Task { child, action } => ViewNode::Task {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::OnAppear { child, action } => ViewNode::OnAppear {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::OnDisappear { child, action } => ViewNode::OnDisappear {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::OnReceive { child, action } => ViewNode::OnReceive {
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::EnvironmentObject { key, value, child } => ViewNode::EnvironmentObject {
                key: key.clone(),
                value: value.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Focused { focus_key, child } => ViewNode::Focused {
                focus_key: focus_key.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::KeyboardShortcut {
                key,
                modifiers,
                child,
                action,
            } => ViewNode::KeyboardShortcut {
                key: key.clone(),
                modifiers: modifiers.clone(),
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::Draggable { payload, child } => ViewNode::Draggable {
                payload: payload.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::DropDestination {
                accepted_types,
                child,
                action,
            } => ViewNode::DropDestination {
                accepted_types: accepted_types.clone(),
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::FileImporter {
                allowed_types,
                child,
                action,
            } => ViewNode::FileImporter {
                allowed_types: allowed_types.clone(),
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::FileExporter {
                document,
                child,
                action,
            } => ViewNode::FileExporter {
                document: document.clone(),
                child: Box::new(child.clone_for_link()),
                action: action.clone(),
            },
            ViewNode::Print { child } => ViewNode::Print {
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Share { item, child } => ViewNode::Share {
                item: item.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::OpenURL { url, child } => ViewNode::OpenURL {
                url: url.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::WebAuthenticationSession {
                url,
                callback_scheme,
                child,
            } => ViewNode::WebAuthenticationSession {
                url: url.clone(),
                callback_scheme: callback_scheme.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Form { children } => ViewNode::Form {
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::Group { children } => ViewNode::Group {
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::Section {
                header,
                footer,
                children,
            } => ViewNode::Section {
                header: header.clone(),
                footer: footer.clone(),
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::ForEach { items, content } => ViewNode::ForEach {
                items: items.clone(),
                content: content.clone(),
            },
            ViewNode::Divider => ViewNode::Divider,
            ViewNode::Toggle { label, is_on } => ViewNode::Toggle {
                label: label.clone(),
                is_on: *is_on,
            },
            ViewNode::Slider {
                minimum,
                maximum,
                value,
            } => ViewNode::Slider {
                minimum: *minimum,
                maximum: *maximum,
                value: *value,
            },
            ViewNode::Stepper {
                minimum,
                maximum,
                step,
                value,
            } => ViewNode::Stepper {
                minimum: *minimum,
                maximum: *maximum,
                step: *step,
                value: *value,
            },
            ViewNode::Picker {
                components,
                selected,
            } => ViewNode::Picker {
                components: components.clone(),
                selected: selected.clone(),
            },
            ViewNode::DatePicker { mode, date } => ViewNode::DatePicker {
                mode: *mode,
                date: *date,
            },
            ViewNode::ColorPicker { color } => ViewNode::ColorPicker { color: *color },
            ViewNode::SecureField { placeholder, text } => ViewNode::SecureField {
                placeholder: placeholder.clone(),
                text: text.clone(),
            },
            ViewNode::TextEditor { text } => ViewNode::TextEditor {
                text: text.clone(),
            },
            ViewNode::ProgressView { progress } => ViewNode::ProgressView {
                progress: *progress,
            },
            ViewNode::Label {
                title,
                system_image,
            } => ViewNode::Label {
                title: title.clone(),
                system_image: system_image.clone(),
            },
            ViewNode::Link { title, url } => ViewNode::Link {
                title: title.clone(),
                url: url.clone(),
            },
            ViewNode::DisclosureGroup {
                label,
                is_expanded,
                children,
            } => ViewNode::DisclosureGroup {
                label: label.clone(),
                is_expanded: *is_expanded,
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::OutlineGroup { items } => ViewNode::OutlineGroup {
                items: items.clone(),
            },
            ViewNode::LazyVStack { spacing, children } => ViewNode::LazyVStack {
                spacing: *spacing,
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::LazyHStack { spacing, children } => ViewNode::LazyHStack {
                spacing: *spacing,
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::LazyHGrid {
                rows,
                items,
                item_size,
            } => ViewNode::LazyHGrid {
                rows: *rows,
                items: items.clone(),
                item_size: *item_size,
            },
            ViewNode::ScrollViewReader { child } => ViewNode::ScrollViewReader {
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Rectangle => ViewNode::Rectangle,
            ViewNode::Circle => ViewNode::Circle,
            ViewNode::Ellipse => ViewNode::Ellipse,
            ViewNode::Capsule => ViewNode::Capsule,
            ViewNode::RoundedRectangle { radius } => ViewNode::RoundedRectangle {
                radius: *radius,
            },
            ViewNode::Gauge {
                label,
                value,
                min,
                max,
            } => ViewNode::Gauge {
                label: label.clone(),
                value: *value,
                min: *min,
                max: *max,
            },
            ViewNode::Grid { rows } => ViewNode::Grid {
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|c| c.clone_for_link()).collect())
                    .collect(),
            },
            ViewNode::LabeledContent { label, content } => ViewNode::LabeledContent {
                label: label.clone(),
                content: Box::new(content.clone_for_link()),
            },
            ViewNode::ControlGroup { children } => ViewNode::ControlGroup {
                children: children.iter().map(|c| c.clone_for_link()).collect(),
            },
            ViewNode::TimelineView {
                interval_ms,
                child,
            } => ViewNode::TimelineView {
                interval_ms: *interval_ms,
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Canvas { width, height } => ViewNode::Canvas {
                width: *width,
                height: *height,
            },
            ViewNode::AsyncImage { url, placeholder } => ViewNode::AsyncImage {
                url: url.clone(),
                placeholder: placeholder.clone(),
            },
            ViewNode::EmptyView => ViewNode::EmptyView,
            ViewNode::ColorView { color } => ViewNode::ColorView {
                color: color.clone(),
            },
            ViewNode::Alert {
                title,
                message,
                buttons,
            } => ViewNode::Alert {
                title: title.clone(),
                message: message.clone(),
                buttons: buttons.clone(),
            },
            ViewNode::ContextMenu { items, child } => ViewNode::ContextMenu {
                items: items.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::StateView { key, value, child } => ViewNode::StateView {
                key: key.clone(),
                value: value.clone(),
                child: Box::new(child.clone_for_link()),
            },
            ViewNode::Spacer => ViewNode::Spacer,
            ViewNode::Modified { child, modifier } => ViewNode::Modified {
                child: Box::new(child.clone_for_link()),
                modifier: modifier.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGColor;

    fn label_texts(rt: &SwiftUIRuntime, root: ViewId) -> Vec<String> {
        rt.ui
            .view(root)
            .unwrap()
            .subviews
            .iter()
            .filter_map(|id| rt.ui.labels.get(id).map(|l| l.text.clone()))
            .collect()
    }

    #[test]
    fn vstack_of_two_texts_becomes_stack_with_two_labels() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![ViewNode::text("One"), ViewNode::text("Two")]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).expect("root is a stack");
        assert_eq!(stack.axis, StackAxis::Vertical);
        assert_eq!(stack.arranged_subviews.len(), 2);
        assert_eq!(label_texts(&rt, root), vec!["One".to_string(), "Two".to_string()]);
        assert_eq!(rt.render_count(), 1);
    }

    #[test]
    fn hstack_lays_out_horizontally() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::hstack(vec![ViewNode::text("A"), ViewNode::text("B")]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(stack.axis, StackAxis::Horizontal);
        let first = stack.arranged_subviews[0];
        let second = stack.arranged_subviews[1];
        assert!(rt.ui.view(first).unwrap().frame.x() < rt.ui.view(second).unwrap().frame.x());
    }

    // Default stack spacing parity scenarios. Expected
    // geometry is hand-derived from the macOS-measured rule:
    // text-like neighbors in a VStack touch, every other
    // pair (and every HStack pair) gaps 8, explicit spacing
    // wins for every pair.

    fn arranged_frames(rt: &SwiftUIRuntime, root: ViewId) -> Vec<CGRect> {
        rt.ui
            .stacks
            .get(&root)
            .expect("root is a stack")
            .arranged_subviews
            .iter()
            .map(|id| rt.ui.view(*id).unwrap().frame)
            .collect()
    }

    fn vertical_gap(first: CGRect, second: CGRect) -> f32 {
        second.y() - (first.y() + first.height())
    }

    fn horizontal_gap(first: CGRect, second: CGRect) -> f32 {
        second.x() - (first.x() + first.width())
    }

    #[test]
    fn default_spacing_gaps_are_per_neighbor_pair() {
        let text = || ViewNode::text("Line");
        let image = || ViewNode::image("photo", 40.0, 40.0);
        // Two Texts in a VStack touch.
        assert_eq!(
            stack_gaps(&[text(), text()], StackAxis::Vertical, None),
            vec![0.0]
        );
        // Three Texts: both pairs touch.
        assert_eq!(
            stack_gaps(&[text(), text(), text()], StackAxis::Vertical, None),
            vec![0.0, 0.0]
        );
        // Text next to a non-text gaps 8, in either order.
        assert_eq!(
            stack_gaps(&[text(), image()], StackAxis::Vertical, None),
            vec![8.0]
        );
        assert_eq!(
            stack_gaps(&[image(), text()], StackAxis::Vertical, None),
            vec![8.0]
        );
        // Mixed column: only the text-text pair touches.
        assert_eq!(
            stack_gaps(&[text(), text(), image(), text()], StackAxis::Vertical, None),
            vec![0.0, 8.0, 8.0]
        );
        // Two images gap 8.
        assert_eq!(
            stack_gaps(&[image(), image()], StackAxis::Vertical, None),
            vec![8.0]
        );
        // No default gap beside a spacer, on either side.
        assert_eq!(
            stack_gaps(
                &[text(), ViewNode::spacer(), image()],
                StackAxis::Vertical,
                None
            ),
            vec![0.0, 0.0]
        );
        assert_eq!(
            stack_gaps(
                &[ViewNode::spacer(), ViewNode::spacer()],
                StackAxis::Vertical,
                None
            ),
            vec![0.0]
        );
        // Sheets, alerts and empty views take no gap.
        assert_eq!(
            stack_gaps(
                &[text(), ViewNode::empty_view(), text()],
                StackAxis::Vertical,
                None
            ),
            vec![0.0, 0.0]
        );
        assert_eq!(
            stack_gaps(
                &[image(), ViewNode::sheet(text())],
                StackAxis::Vertical,
                None
            ),
            vec![0.0]
        );
        assert_eq!(
            stack_gaps(
                &[
                    ViewNode::alert("Title", "Message", vec!["OK".to_string()]),
                    image()
                ],
                StackAxis::Vertical,
                None
            ),
            vec![0.0]
        );
        // An HStack gaps 8 even between Texts.
        assert_eq!(
            stack_gaps(&[text(), text()], StackAxis::Horizontal, None),
            vec![8.0]
        );
        // Explicit spacing wins for every pair, including an
        // explicit 8 between Texts and an explicit 0 next to
        // a non-text.
        assert_eq!(
            stack_gaps(&[text(), text()], StackAxis::Vertical, Some(8.0)),
            vec![8.0]
        );
        assert_eq!(
            stack_gaps(&[text(), image()], StackAxis::Vertical, Some(0.0)),
            vec![0.0]
        );
        assert_eq!(
            stack_gaps(&[text(), image(), text()], StackAxis::Vertical, Some(20.0)),
            vec![20.0, 20.0]
        );
        // Explicit spacing stays uniform beside a spacer,
        // and an HStack's default gap beside a spacer is the
        // uniform 8: the no-gap-beside-spacer rule is the
        // default VStack's per-pair rule.
        assert_eq!(
            stack_gaps(
                &[text(), ViewNode::spacer(), text()],
                StackAxis::Vertical,
                Some(20.0)
            ),
            vec![20.0, 20.0]
        );
        assert_eq!(
            stack_gaps(
                &[text(), ViewNode::spacer(), text()],
                StackAxis::Horizontal,
                None
            ),
            vec![8.0, 8.0]
        );
        // A no-gap view takes no gap even under explicit
        // spacing.
        assert_eq!(
            stack_gaps(
                &[text(), ViewNode::empty_view(), text()],
                StackAxis::Vertical,
                Some(20.0)
            ),
            vec![0.0, 0.0]
        );
        // Fewer than two children: no pairs, no gaps.
        assert!(stack_gaps(&[text()], StackAxis::Vertical, None).is_empty());
        assert!(stack_gaps(&[], StackAxis::Vertical, None).is_empty());
    }

    #[test]
    fn text_edge_classification_follows_the_measured_rule() {
        let edge = |node: &ViewNode| {
            stack_spacing_edge(node, StackAxis::Vertical, StackEdgeSide::Start)
        };
        let text = ViewNode::text("Line");
        assert_eq!(edge(&text), StackSpacingEdge::Text);
        // A symbol image is text-like; a plain image is not.
        assert_eq!(
            edge(&ViewNode::system_image("star.fill", 16.0, 16.0)),
            StackSpacingEdge::Text
        );
        assert_eq!(
            edge(&ViewNode::image("photo", 40.0, 40.0)),
            StackSpacingEdge::Other
        );
        // Buttons and shapes are not text.
        assert_eq!(
            edge(&ViewNode::button("Tap", || {})),
            StackSpacingEdge::Other
        );
        // Seen through .frame, .background, .border and
        // .foregroundColor.
        assert_eq!(
            edge(&ViewNode::text("Line").frame(Some(80.0), None)),
            StackSpacingEdge::Text
        );
        assert_eq!(
            edge(&ViewNode::text("Line").background(CGColor::rgb(1.0, 0.0, 0.0))),
            StackSpacingEdge::Text
        );
        assert_eq!(
            edge(&ViewNode::text("Line").border(CGColor::rgb(0.0, 0.0, 1.0), 1.0)),
            StackSpacingEdge::Text
        );
        assert_eq!(
            edge(&ViewNode::text("Line").foreground_color(CGColor::rgb(0.0, 0.5, 0.0))),
            StackSpacingEdge::Text
        );
        // Stacked see-through modifiers still see through.
        assert_eq!(
            edge(
                &ViewNode::text("Line")
                    .frame(None, Some(24.0))
                    .background(CGColor::rgb(1.0, 1.0, 0.0))
            ),
            StackSpacingEdge::Text
        );
        // .padding breaks the text edge, as does any other
        // modifier outside the see-through set.
        assert_eq!(
            edge(&ViewNode::text("Line").padding(8.0)),
            StackSpacingEdge::Other
        );
        // .font keeps the content's edge.
        assert_eq!(
            edge(&ViewNode::text("Line").font(20.0)),
            StackSpacingEdge::Text
        );
        assert_eq!(
            edge(&ViewNode::image("photo", 40.0, 40.0).font(20.0)),
            StackSpacingEdge::Other
        );
        // A state host passes the edge through.
        assert_eq!(
            edge(&ViewNode::state_view("count", "1", ViewNode::text("Line"))),
            StackSpacingEdge::Text
        );
        // A nested column presents the child at that edge: a
        // column starting with text, ending with an image.
        let column = ViewNode::vstack(vec![
            ViewNode::text("Head"),
            ViewNode::image("photo", 40.0, 40.0),
        ]);
        assert_eq!(
            stack_spacing_edge(&column, StackAxis::Vertical, StackEdgeSide::Start),
            StackSpacingEdge::Text
        );
        assert_eq!(
            stack_spacing_edge(&column, StackAxis::Vertical, StackEdgeSide::End),
            StackSpacingEdge::Other
        );
        // A row in a column needs every child text at the
        // edge.
        let text_row = ViewNode::hstack(vec![ViewNode::text("A"), ViewNode::text("B")]);
        assert_eq!(edge(&text_row), StackSpacingEdge::Text);
        let mixed_row = ViewNode::hstack(vec![
            ViewNode::text("A"),
            ViewNode::image("photo", 40.0, 40.0),
        ]);
        assert_eq!(edge(&mixed_row), StackSpacingEdge::Other);
        // An empty stack takes no gap.
        assert_eq!(
            edge(&ViewNode::vstack(vec![])),
            StackSpacingEdge::NoGap
        );
        // A spacer presents a spacer edge on both sides.
        assert_eq!(edge(&ViewNode::spacer()), StackSpacingEdge::Spacer);
        assert_eq!(
            stack_spacing_edge(
                &ViewNode::spacer(),
                StackAxis::Vertical,
                StackEdgeSide::End
            ),
            StackSpacingEdge::Spacer
        );
        // Sheets, alerts and empty views take no gap.
        assert_eq!(
            edge(&ViewNode::sheet(ViewNode::text("Sheet"))),
            StackSpacingEdge::NoGap
        );
        assert_eq!(
            edge(&ViewNode::alert("Title", "Message", vec!["OK".to_string()])),
            StackSpacingEdge::NoGap
        );
        assert_eq!(edge(&ViewNode::empty_view()), StackSpacingEdge::NoGap);
        // A real ZStack stays other, even around a text; the
        // background color modifier above keeps the edge.
        assert_eq!(
            edge(&ViewNode::zstack(vec![ViewNode::text("Line")])),
            StackSpacingEdge::Other
        );
        // A group is transparent: its edge child decides,
        // and a no-gap child at the edge does not hide the
        // text behind it.
        assert_eq!(
            edge(&ViewNode::group(vec![
                ViewNode::empty_view(),
                ViewNode::text("Line")
            ])),
            StackSpacingEdge::Text
        );
        assert_eq!(
            stack_spacing_edge(
                &ViewNode::vstack(vec![ViewNode::text("Line"), ViewNode::empty_view()]),
                StackAxis::Vertical,
                StackEdgeSide::End
            ),
            StackSpacingEdge::Text
        );
        // A column whose edge child is a spacer presents a
        // spacer edge.
        assert_eq!(
            edge(&ViewNode::vstack(vec![
                ViewNode::spacer(),
                ViewNode::text("Line")
            ])),
            StackSpacingEdge::Spacer
        );
    }

    #[test]
    fn default_vstack_of_two_texts_touches() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![ViewNode::text("One"), ViewNode::text("Two")]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(frames.len(), 2);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        // The pair gap is recorded as custom spacing after
        // the first child.
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[0]),
            Some(0.0)
        );
    }

    #[test]
    fn default_vstack_text_and_non_text_gap_eight() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One"),
            ViewNode::button("Tap", || {}),
            ViewNode::text("Two"),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 8.0);
        assert_eq!(vertical_gap(frames[1], frames[2]), 8.0);
    }

    #[test]
    fn default_hstack_of_two_texts_gaps_eight() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::hstack(vec![ViewNode::text("A"), ViewNode::text("B")]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(horizontal_gap(frames[0], frames[1]), 8.0);
    }

    #[test]
    fn explicit_spacing_wins_over_the_default_rule() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack_with_spacing(
            vec![ViewNode::text("One"), ViewNode::text("Two")],
            20.0,
        );
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 20.0);
        // Explicit spacing rides the stack's uniform spacing;
        // no custom spacing is recorded.
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(stack.spacing, 20.0);
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[0]),
            None
        );
    }

    #[test]
    fn font_wrapped_text_keeps_the_text_edge() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One").font(20.0),
            ViewNode::text("Two"),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
    }

    #[test]
    fn default_vstack_images_gap_eight() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::image("a", 40.0, 40.0),
            ViewNode::image("b", 40.0, 40.0),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 8.0);
    }

    #[test]
    fn default_vstack_no_gap_beside_spacer() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One"),
            ViewNode::spacer(),
            ViewNode::image("photo", 40.0, 40.0),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(frames.len(), 3);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        assert_eq!(vertical_gap(frames[1], frames[2]), 0.0);
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[0]),
            Some(0.0)
        );
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[1]),
            Some(0.0)
        );
    }

    #[test]
    fn default_vstack_empty_view_takes_no_gap() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One"),
            ViewNode::empty_view(),
            ViewNode::text("Two"),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        assert_eq!(vertical_gap(frames[1], frames[2]), 0.0);
    }

    #[test]
    fn unrecorded_pair_gap_falls_back_to_uniform() {
        // Gaps [0, 8] against a uniform 8: only the touching
        // pair records a custom spacing; the other pair has
        // none and layout falls back to the uniform 8.
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One"),
            ViewNode::text("Two"),
            ViewNode::image("photo", 40.0, 40.0),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        assert_eq!(vertical_gap(frames[1], frames[2]), 8.0);
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(stack.spacing, DEFAULT_STACK_SPACING);
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[0]),
            Some(0.0)
        );
        assert_eq!(
            rt.ui.custom_spacing_after(root, stack.arranged_subviews[1]),
            None
        );
    }

    #[test]
    fn single_child_stack_stays_one_child() {
        // VStack { VStack { Text; Text } }: the inner stack
        // is one arranged subview of the outer, carrying its
        // own per-pair gap; nothing is flattened.
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![ViewNode::vstack(vec![
            ViewNode::text("One"),
            ViewNode::text("Two"),
        ])]);
        let root = rt.render(&node).unwrap();
        let outer = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(outer.arranged_subviews.len(), 1);
        let inner_id = outer.arranged_subviews[0];
        let inner = rt.ui.stacks.get(&inner_id).expect("child is a stack");
        assert_eq!(inner.arranged_subviews.len(), 2);
        let inner_frames: Vec<CGRect> = inner
            .arranged_subviews
            .iter()
            .map(|id| rt.ui.view(*id).unwrap().frame)
            .collect();
        assert_eq!(vertical_gap(inner_frames[0], inner_frames[1]), 0.0);
    }

    #[test]
    fn nested_stack_keeps_its_own_explicit_spacing() {
        // A text above an inner stack: the outer gap follows
        // the inner stack's start edge (text, so they touch),
        // while the inner pair keeps its explicit 20.
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("Head"),
            ViewNode::vstack_with_spacing(
                vec![ViewNode::text("One"), ViewNode::text("Two")],
                20.0,
            ),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(frames.len(), 2);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        let outer = rt.ui.stacks.get(&root).unwrap();
        let inner_id = outer.arranged_subviews[1];
        let inner = rt.ui.stacks.get(&inner_id).unwrap();
        assert_eq!(inner.spacing, 20.0);
        let inner_frames: Vec<CGRect> = inner
            .arranged_subviews
            .iter()
            .map(|id| rt.ui.view(*id).unwrap().frame)
            .collect();
        assert_eq!(vertical_gap(inner_frames[0], inner_frames[1]), 20.0);
    }

    #[test]
    fn default_lazy_vstack_texts_touch() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::lazy_vstack(vec![
            ViewNode::text("One"),
            ViewNode::text("Two"),
            ViewNode::spacer(),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
        assert_eq!(vertical_gap(frames[1], frames[2]), 0.0);
    }

    #[test]
    fn frame_wrapped_text_keeps_the_text_edge() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One").frame(Some(120.0), None),
            ViewNode::text("Two"),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 0.0);
    }

    #[test]
    fn padded_text_breaks_the_text_edge() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::text("One").padding(8.0),
            ViewNode::text("Two"),
        ]);
        let root = rt.render(&node).unwrap();
        let frames = arranged_frames(&rt, root);
        assert_eq!(vertical_gap(frames[0], frames[1]), 8.0);
    }

    #[test]
    fn state_change_re_renders_with_new_text() {
        let counter = State::new(20);
        let body = |counter: &State<i32>| {
            ViewNode::vstack(vec![
                ViewNode::text(&format!("Count: {}", counter.get())),
                ViewNode::button("Tap", {
                    let counter = counter.clone();
                    move || counter.set(counter.get() + 1)
                }),
            ])
        };
        let mut rt = SwiftUIRuntime::new();
        let root = rt.render(&body(&counter)).unwrap();
        assert_eq!(label_texts(&rt, root), vec!["Count: 20".to_string()]);
        let button = rt
            .ui
            .view(root)
            .unwrap()
            .subviews
            .iter()
            .copied()
            .find(|id| rt.ui.buttons.contains_key(id))
            .unwrap();
        rt.tap_button(button).unwrap();
        rt.tap_button(button).unwrap();
        assert_eq!(counter.get(), 22);
        let root = rt.update(&body(&counter)).unwrap();
        assert_eq!(label_texts(&rt, root), vec!["Count: 22".to_string()]);
        assert_eq!(rt.render_count(), 2);
    }

    #[test]
    fn binding_writes_through_to_state() {
        let state = State::new(0);
        let binding = state.binding();
        binding.set(5);
        assert_eq!(state.get(), 5);
        binding.set(5);
        assert_eq!(binding.get(), 5);
    }

    #[test]
    fn modifiers_apply_to_rendered_view() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::text("Hi")
            .padding(10.0)
            .background(CGColor::red())
            .foreground_color(CGColor::blue())
            .font(24.0);
        let root = rt.render(&node).unwrap();
        // Padding renders a wrapper view; the label sits
        // inside it at the padding inset, and the background
        // paints the wrapper.
        let label_id = rt.ui.view(root).unwrap().subviews[0];
        let label = rt.ui.labels.get(&label_id).unwrap();
        assert_eq!(label.text_color, CGColor::blue());
        assert_eq!(label.font.size, 24.0);
        assert_eq!(rt.ui.view(root).unwrap().background_color, Some(CGColor::red()));
        let label_frame = rt.ui.view(label_id).unwrap().frame;
        assert!((label_frame.x() - 10.0).abs() < 0.01);
        assert!((label_frame.y() - 10.0).abs() < 0.01);
        let root_frame = rt.ui.view(root).unwrap().frame;
        assert!((root_frame.width() - (label_frame.width() + 20.0)).abs() < 0.01);
    }

    #[test]
    fn list_renders_table_rows() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::list(vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        let root = rt.render(&node).unwrap();
        let table = rt.ui.tables.get(&root).unwrap();
        assert_eq!(table.number_of_sections(), 1);
        assert_eq!(table.number_of_rows(0), Some(3));
        assert_eq!(table.cell_for_row(0, 1), Some("b"));
    }

    #[test]
    fn navigation_view_pushes_destination() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::navigation_view(
            ViewNode::vstack(vec![
                ViewNode::text("Home"),
                ViewNode::navigation_link(ViewNode::text("Detail"), "Go"),
            ]),
            "Home",
        );
        let _root = rt.render(&node).unwrap();
        let nav = rt.nav_controller().expect("nav controller exists");
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 1);
        // The link button is the second arranged subview of the root stack.
        let link = rt
            .ui
            .view(rt.root_view().unwrap())
            .unwrap()
            .subviews
            .iter()
            .copied()
            .find(|id| rt.ui.buttons.contains_key(id))
            .unwrap();
        rt.tap_link(link).unwrap();
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 2);
    }

    #[test]
    fn observed_object_publishes_on_update() {
        let model = ObservedObject::new(vec![1, 2]);
        let received = std::sync::Arc::new(std::sync::Mutex::new(0));
        let received2 = received.clone();
        let _c = model
            .change_publisher()
            .sink(move |_| *received2.lock().unwrap() += 1);
        model.update(|v| v.push(3));
        assert_eq!(*received.lock().unwrap(), 1);
        assert_eq!(model.with(|v| v.len()), 3);
    }

    #[test]
    fn observable_field_publishes_values() {
        let field = ObservableField::new(0);
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received2 = received.clone();
        let _c = field
            .publisher()
            .sink(move |v| received2.lock().unwrap().push(v));
        field.set(1);
        field.set(2);
        assert_eq!(*received.lock().unwrap(), vec![0, 1, 2]);
    }

    #[test]
    fn zstack_overlaps_children() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::zstack(vec![ViewNode::text("Back"), ViewNode::text("Front")]);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.ui.view(root).unwrap().subviews.len(), 2);
        let first = rt.ui.view(root).unwrap().subviews[0];
        let second = rt.ui.view(root).unwrap().subviews[1];
        let first_frame = rt.ui.view(first).unwrap().frame;
        let second_frame = rt.ui.view(second).unwrap().frame;
        // Children keep their own sizes and center on each
        // other: "Front" (44.61 wide) sizes the stack, "Back"
        // (41.27 wide) centers inside it.
        assert!((first_frame.width() - 41.271484).abs() < 0.01);
        assert!((second_frame.width() - 44.6084).abs() < 0.01);
        assert!((first_frame.x() - 1.668457).abs() < 0.01);
        assert_eq!(second_frame.x(), 0.0);
        assert_eq!(first_frame.y(), second_frame.y());
        assert_eq!(first_frame.height(), second_frame.height());
    }

    #[test]
    fn tap_button_without_action_fails() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::text("No button here");
        let root = rt.render(&node).unwrap();
        let err = rt.tap_button(root).unwrap_err();
        assert!(matches!(err, SwiftUIError::NoAction(_)));
    }

    #[test]
    fn navigation_stack_push_pop_tracks_path() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::navigation_stack(ViewNode::text("Home"), "Home");
        rt.render(&node).unwrap();
        let nav = rt.nav_controller().expect("stack nav exists");
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 1);
        assert_eq!(rt.stack_path(nav), vec!["Home".to_string()]);
        rt.push_stack(nav, &ViewNode::text("Detail"), "Detail").unwrap();
        rt.push_stack(nav, &ViewNode::text("More"), "More").unwrap();
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 3);
        assert_eq!(
            rt.stack_path(nav),
            vec!["Home".to_string(), "Detail".to_string(), "More".to_string()]
        );
        assert_eq!(rt.pop_stack(nav).unwrap(), Some("More".to_string()));
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 2);
        let removed = rt.pop_stack_to_root(nav).unwrap();
        assert_eq!(removed, vec!["Detail".to_string()]);
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 1);
        assert_eq!(rt.stack_path(nav), vec!["Home".to_string()]);
        assert_eq!(rt.pop_stack(nav).unwrap(), None);
    }

    #[test]
    fn sheet_presents_and_dismisses() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::sheet(ViewNode::text("Sheet content"));
        let root = rt.render(&node).unwrap();
        assert!(rt.sheet_presented());
        let (controller, view) = rt.presented_sheet().unwrap();
        assert_eq!(view, root);
        assert_eq!(rt.ui.labels[&view].text, "Sheet content");
        assert!(rt.ui.controllers[&controller].loaded);
        assert!(rt.dismiss_sheet());
        assert!(!rt.sheet_presented());
        assert!(!rt.dismiss_sheet());
    }

    #[test]
    fn tab_view_selects_tabs_with_lifecycle() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::tab_view(vec![
            ("First".to_string(), ViewNode::text("First tab")),
            ("Second".to_string(), ViewNode::text("Second tab")),
        ]);
        rt.render(&node).unwrap();
        let tab = rt.tab_view().expect("tab view exists");
        let tab_ctrl = &rt.ui.tab_controllers[&tab];
        assert_eq!(tab_ctrl.selected_index, 0);
        let first = tab_ctrl.selected_controller().unwrap();
        let first_view = rt.ui.controllers[&first].view.unwrap();
        assert_eq!(rt.ui.labels[&first_view].text, "First tab");
        assert!(rt.select_tab_view(1).unwrap());
        let tab_ctrl = &rt.ui.tab_controllers[&tab];
        assert_eq!(tab_ctrl.selected_index, 1);
        let second = tab_ctrl.selected_controller().unwrap();
        assert_ne!(first, second);
        let second_view = rt.ui.controllers[&second].view.unwrap();
        assert_eq!(rt.ui.labels[&second_view].text, "Second tab");
        // The outgoing controller disappeared, the new one appeared.
        assert!(rt.ui.controllers[&first]
            .lifecycle
            .contains(&"viewWillDisappear".to_string()));
        assert!(rt.ui.controllers[&second]
            .lifecycle
            .contains(&"viewDidAppear".to_string()));
        assert!(!rt.select_tab_view(9).unwrap());
    }

    #[test]
    fn scroll_view_offsets_content() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::scroll_view(ViewNode::text("Long content"), 390.0, 2000.0);
        let root = rt.render(&node).unwrap();
        let scroll = rt.ui.scroll_views.get(&root).expect("scroll view");
        assert_eq!(scroll.content_size, CGSize::new(390.0, 2000.0));
        assert_eq!(scroll.content_offset, CGPoint::new(0.0, 0.0));
        rt.scroll_to(root, 0.0, 500.0).unwrap();
        assert_eq!(
            rt.ui.scroll_views[&root].content_offset,
            CGPoint::new(0.0, 500.0)
        );
        // Offsets clamp to the content size minus the
        // viewport. The root scroll view is proposed the
        // safe area, so its viewport is 763 tall
        // (844 - 47 top - 34 bottom), not the full screen.
        rt.scroll_to(root, 0.0, 5000.0).unwrap();
        assert_eq!(
            rt.ui.scroll_views[&root].content_offset.y,
            2000.0 - 763.0
        );
    }

    #[test]
    fn lazy_vgrid_wraps_rows_in_collection_view() {
        let mut rt = SwiftUIRuntime::new();
        let items: Vec<String> = (0..7).map(|i| format!("item {i}")).collect();
        let node = ViewNode::lazy_vgrid(3, items, 120.0, 44.0);
        let root = rt.render(&node).unwrap();
        let grid = rt.ui.collections.get(&root).expect("collection view");
        assert_eq!(grid.number_of_items(0), Some(7));
        // 390 wide, 120 item, 8 spacing: 3 per row.
        let positions = grid.layout_positions(0, 390.0);
        assert_eq!(positions.len(), 7);
        assert_eq!(positions[0].y(), 0.0);
        assert_eq!(positions[2].y(), 0.0);
        assert_eq!(positions[3].y(), 44.0 + 8.0);
        assert_eq!(positions[6].y(), 2.0 * (44.0 + 8.0));
        assert_eq!(grid.cell_for_item(0, 5), Some("item 5"));
    }

    #[test]
    fn with_animation_records_transition_and_runs_change() {
        let mut rt = SwiftUIRuntime::new();
        let counter = State::new(0);
        rt.with_animation(Animation::ease_in_out(300), "counter 0 -> 1", || {
            counter.set(1);
        });
        rt.with_animation(Animation::spring(500), "counter 1 -> 2", || {
            counter.set(2);
        });
        assert_eq!(counter.get(), 2);
        assert_eq!(rt.animations().len(), 2);
        assert_eq!(rt.animations()[0].animation.duration_ms, 300);
        assert_eq!(
            rt.animations()[0].animation.curve,
            AnimationCurve::EaseInOut
        );
        assert_eq!(rt.animations()[0].description, "counter 0 -> 1");
        assert_eq!(rt.animations()[1].animation.curve, AnimationCurve::Spring);
    }

    #[test]
    fn environment_value_set_by_node_and_read_back() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::environment(
            "colorScheme",
            "dark",
            ViewNode::environment("locale", "en_US", ViewNode::text("Themed")),
        );
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.environment_value("colorScheme"), Some("dark"));
        assert_eq!(rt.environment().locale(), Some("en_US"));
        assert_eq!(rt.environment().color_scheme(), Some("dark"));
        assert_eq!(rt.ui.labels[&root].text, "Themed");
        rt.set_environment_value("sizeCategory", "large");
        assert_eq!(rt.environment().size_category(), Some("large"));
        assert_eq!(rt.environment_value("missing"), None);
    }

    #[test]
    fn geometry_reader_measures_child_in_offered_size() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::geometry_reader(ViewNode::text("Measured"), 390.0, 100.0);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.geometry_size(root), Some(CGSize::new(390.0, 100.0)));
        // The reader view carries the offered size; the child
        // label sits at its top-leading corner at its own size.
        let label_id = rt.ui.view(root).unwrap().subviews[0];
        assert_eq!(rt.ui.labels[&label_id].text, "Measured");
        let label_frame = rt.ui.view(label_id).unwrap().frame;
        assert_eq!(label_frame.x(), 0.0);
        assert_eq!(label_frame.y(), 0.0);
        let frame = rt.ui.view(root).unwrap().frame;
        assert_eq!(frame.width(), 390.0);
        assert_eq!(frame.height(), 100.0);
        assert_eq!(rt.geometry_size(ViewId(9999)), None);
    }

    #[test]
    fn preference_key_bubbles_value_up() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::preference("title", "Detail", ViewNode::text("Body")),
            ViewNode::text("Other"),
        ]);
        rt.render(&node).unwrap();
        assert_eq!(rt.preference_value("title"), Some("Detail"));
        assert_eq!(rt.preference_value("missing"), None);
    }

    #[test]
    fn matched_geometry_pairs_source_and_destination() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::hstack(vec![
            ViewNode::matched_geometry("hero", "ns", ViewNode::text("Source")),
            ViewNode::matched_geometry("hero", "ns", ViewNode::text("Dest")),
            ViewNode::matched_geometry("other", "ns", ViewNode::text("Unpaired")),
        ]);
        rt.render(&node).unwrap();
        let pairs = rt.matched_geometry_pairs();
        assert_eq!(pairs.len(), 1);
        let (src, dst) = pairs[0];
        assert_eq!(rt.ui.labels[&src].text, "Source");
        assert_eq!(rt.ui.labels[&dst].text, "Dest");
    }

    #[test]
    fn focus_state_drives_first_responder() {
        let focus = FocusState::new();
        assert_eq!(focus.focused(), None);
        focus.focus("email");
        assert_eq!(focus.focused(), Some("email".to_string()));
        let mut rt = SwiftUIRuntime::new();
        rt.set_focus(&focus);
        assert_eq!(rt.focused_field(), Some("email"));
        let node = ViewNode::vstack(vec![
            ViewNode::text_field_focused("Email", "email"),
            ViewNode::text_field("Password"),
        ]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        let email = stack.arranged_subviews[0];
        let password = stack.arranged_subviews[1];
        assert!(rt.ui.text_fields[&email].is_first_responder);
        assert!(!rt.ui.text_fields[&password].is_first_responder);
        // Clearing focus resigns on the next render.
        focus.clear();
        rt.set_focus(&focus);
        assert_eq!(rt.focused_field(), None);
        let root = rt.update(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert!(!rt.ui.text_fields[&stack.arranged_subviews[0]].is_first_responder);
    }

    #[test]
    fn toolbar_items_dialog_choice_search_and_refresh() {
        let mut rt = SwiftUIRuntime::new();
        let refreshed = Rc::new(RefCell::new(0));
        let refreshed2 = refreshed.clone();
        let node = ViewNode::toolbar(
            vec!["Edit".to_string(), "Share".to_string()],
            ViewNode::confirmation_dialog(
                "Delete?",
                vec!["Delete".to_string(), "Cancel".to_string()],
                ViewNode::searchable(
                    "hello",
                    ViewNode::refreshable(ViewNode::text("List"), move || {
                        *refreshed2.borrow_mut() += 1;
                    }),
                ),
            ),
        );
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.toolbar_items(), vec!["Edit".to_string(), "Share".to_string()]);
        assert_eq!(
            rt.dialogs(),
            vec![(
                "Delete?".to_string(),
                vec!["Delete".to_string(), "Cancel".to_string()]
            )]
        );
        assert_eq!(rt.search_query(), Some("hello"));
        assert!(!rt.choose_dialog_button("Delete?", "Nope"));
        assert!(!rt.choose_dialog_button("Missing?", "Delete"));
        assert!(rt.choose_dialog_button("Delete?", "Cancel"));
        assert_eq!(
            rt.dialog_choices(),
            vec![("Delete?".to_string(), "Cancel".to_string())]
        );
        assert_eq!(rt.refresh_count(), 0);
        assert!(rt.refresh(root).unwrap());
        assert_eq!(*refreshed.borrow(), 1);
        assert_eq!(rt.refresh_count(), 1);
        assert!(rt.refresh(root).unwrap());
        assert_eq!(rt.refresh_count(), 2);
        assert!(!rt.refresh(ViewId(9999)).unwrap());
    }

    #[test]
    fn chart_records_marks_count_and_total() {
        let mut rt = SwiftUIRuntime::new();
        let marks: Vec<ChartMark> = (0..42).map(|i| ChartMark::bar(&format!("d{i}"), 1.0)).collect();
        let node = ViewNode::chart(marks);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.chart_point_count(root), 42);
        assert_eq!(rt.chart_total(root), 42.0);
        let rendered = rt.chart_marks(root).unwrap();
        assert_eq!(rendered[0].kind, ChartMarkKind::Bar);
        assert_eq!(rendered[41].label, "d41");
        assert_eq!(rt.chart_point_count(ViewId(9999)), 0);
        assert_eq!(rt.chart_total(ViewId(9999)), 0.0);

        // A line series sums its values the same way.
        let node = ViewNode::chart(vec![
            ChartMark::line("a", 20.0),
            ChartMark::line("b", 22.0),
        ]);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.chart_point_count(root), 2);
        assert_eq!(rt.chart_total(root), 42.0);
        assert_eq!(rt.chart_marks(root).unwrap()[1].kind, ChartMarkKind::Line);
    }

    #[test]
    fn map_records_region_annotations_and_location() {
        let mut rt = SwiftUIRuntime::new();
        let region = MapRegion::new(37.3349, -122.0090, 0.1, 0.1);
        assert!(region.contains(37.3349, -122.0090));
        assert!(!region.contains(38.0, -122.0090));
        let node = ViewNode::map(
            region,
            vec![
                MapAnnotation::new("HQ", 37.3349, -122.0090),
                MapAnnotation::new("Cafe", 37.33, -122.01),
            ],
            true,
        );
        let root = rt.render(&node).unwrap();
        let (rendered_region, annotations, shows_location) = rt.map_state(root).unwrap();
        assert_eq!(*rendered_region, region);
        assert_eq!(annotations.len(), 2);
        assert_eq!(annotations[0].title, "HQ");
        assert!(*shows_location);
        assert!(rt.map_state(ViewId(9999)).is_none());
    }

    #[test]
    fn photos_picker_selection_changes_and_share_link_records() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::photos_picker("Pick photos", vec!["photo1".to_string()]),
            ViewNode::share_link("https://example.com/42", "Check this out"),
        ]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        let picker = stack.arranged_subviews[0];
        let share = stack.arranged_subviews[1];
        assert_eq!(
            rt.picker_selection(picker),
            Some(["photo1".to_string()].as_slice())
        );
        assert!(rt.select_photos(
            picker,
            vec!["photo1".to_string(), "photo2".to_string()]
        ));
        assert_eq!(rt.picker_selection(picker).unwrap().len(), 2);
        assert!(!rt.select_photos(share, vec!["x".to_string()]));
        assert_eq!(
            rt.share_link(share),
            Some(&(
                "https://example.com/42".to_string(),
                "Check this out".to_string()
            ))
        );
        assert!(rt.share_link(picker).is_none());
    }

    #[test]
    fn content_unavailable_scroll_position_on_change_and_task() {
        let mut rt = SwiftUIRuntime::new();
        let changed = Rc::new(RefCell::new(0));
        let changed2 = changed.clone();
        let tasked = Rc::new(RefCell::new(0));
        let tasked2 = tasked.clone();
        let node = ViewNode::vstack(vec![
            ViewNode::content_unavailable("No items", "Nothing here yet"),
            ViewNode::scroll_position(
                100.0,
                ViewNode::on_change(ViewNode::text("Watched"), move || {
                    *changed2.borrow_mut() += 1;
                }),
            ),
            ViewNode::task(ViewNode::text("Loaded"), move || {
                *tasked2.borrow_mut() += 1;
            }),
        ]);
        let root = rt.render(&node).unwrap();
        // The task action runs once at render time.
        assert_eq!(rt.task_runs(), 1);
        assert_eq!(*tasked.borrow(), 1);
        assert_eq!(
            rt.content_unavailable(),
            Some(&("No items".to_string(), "Nothing here yet".to_string()))
        );
        let stack = rt.ui.stacks.get(&root).unwrap();
        let scroll = stack.arranged_subviews[1];
        assert_eq!(rt.scroll_position(scroll), Some(100.0));
        assert_eq!(rt.ui.scroll_views[&scroll].content_offset.y, 100.0);
        assert!(rt.set_scroll_position(scroll, 200.0).unwrap());
        assert_eq!(rt.scroll_position(scroll), Some(200.0));
        assert!(!rt.set_scroll_position(ViewId(9999), 10.0).unwrap());
        // The on-change action lives on the text view inside the
        // scroll view.
        let watched = rt.ui.view(scroll).unwrap().subviews[0];
        assert_eq!(rt.change_count(), 0);
        assert!(rt.trigger_change(watched));
        assert_eq!(*changed.borrow(), 1);
        assert_eq!(rt.change_count(), 1);
        assert!(!rt.trigger_change(ViewId(9999)));
    }
    #[test]
    fn full_screen_cover_presents_and_dismisses() {
        let mut rt = SwiftUIRuntime::new();
        let cover = ViewNode::full_screen_cover(ViewNode::text("Cover"));
        let view = rt.render(&cover).unwrap();
        assert!(rt.full_screen_cover_presented());
        let (controller, cover_view) = rt.presented_full_screen_cover().unwrap();
        assert_eq!(cover_view, view);
        assert_eq!(
            rt.ui.controllers[&controller].class_name,
            "SwiftUIFullScreenCoverController"
        );
        assert!(!rt.sheet_presented());
        assert!(rt.dismiss_full_screen_cover());
        assert!(!rt.full_screen_cover_presented());
        assert!(!rt.dismiss_full_screen_cover());
    }

    #[test]
    fn popover_presents_and_dismisses() {
        let mut rt = SwiftUIRuntime::new();
        rt.render(&ViewNode::popover(ViewNode::text("Pop"))).unwrap();
        assert!(rt.popover_presented());
        assert_eq!(
            rt.ui.controllers[&rt.presented_popover().unwrap().0].class_name,
            "SwiftUIPopoverController"
        );
        assert!(rt.dismiss_popover());
        assert!(!rt.popover_presented());
    }

    #[test]
    fn menu_offers_items_and_records_choices() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::menu(
            "More",
            vec!["Edit".to_string(), "Delete".to_string(), "Share".to_string()],
        );
        let id = rt.render(&node).unwrap();
        assert_eq!(
            rt.menu_items(id).unwrap(),
            &["Edit".to_string(), "Delete".to_string(), "Share".to_string()]
        );
        assert!(rt.choose_menu_item(id, "Delete"));
        assert!(!rt.choose_menu_item(id, "Rename"));
        assert_eq!(rt.menu_choices(), &[(id, "Delete".to_string())]);
    }

    #[test]
    fn swipe_actions_record_and_run() {
        let mut rt = SwiftUIRuntime::new();
        let row = ViewNode::swipe_actions(
            vec!["Delete".to_string(), "Archive".to_string()],
            SwipeEdge::Trailing,
            ViewNode::text("Row"),
        );
        let id = rt.render(&row).unwrap();
        let (edge, actions) = rt.swipe_actions_for(id).unwrap();
        assert_eq!(*edge, SwipeEdge::Trailing);
        assert_eq!(actions.len(), 2);
        assert!(rt.perform_swipe_action(id, "Archive"));
        assert!(!rt.perform_swipe_action(id, "Flag"));
        assert_eq!(rt.swipe_invocations(), &[(id, "Archive".to_string())]);
    }

    #[test]
    fn navigation_title_tab_item_and_badge_record() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::navigation_title(
            "Inbox",
            ViewNode::tab_item(
                "Inbox",
                Some("tray.fill"),
                ViewNode::badge("21", ViewNode::text("Mail")),
            ),
        );
        let id = rt.render(&node).unwrap();
        assert_eq!(rt.navigation_title(), Some("Inbox"));
        assert_eq!(
            rt.tab_item(id).unwrap(),
            &("Inbox".to_string(), Some("tray.fill".to_string()))
        );
        assert_eq!(rt.badge(id), Some("21"));
    }

    #[test]
    fn round_8_gestures_record_and_trigger() {
        use std::cell::Cell;
        use std::rc::Rc;
        let hovered = Rc::new(Cell::new(false));
        let tapped = Rc::new(Cell::new(0u32));
        let pressed = Rc::new(Cell::new(0u32));
        let gestured = Rc::new(Cell::new(0u32));
        let simultaneous = Rc::new(Cell::new(0u32));
        let priority = Rc::new(Cell::new(0u32));
        let h = hovered.clone();
        let t = tapped.clone();
        let p = pressed.clone();
        let g = gestured.clone();
        let s = simultaneous.clone();
        let hp = priority.clone();
        let node = ViewNode::vstack(vec![
            ViewNode::on_hover(ViewNode::text("H"), move |over| h.set(over)),
            ViewNode::on_tap_gesture(ViewNode::text("T"), move || t.set(t.get() + 1)),
            ViewNode::on_long_press_gesture(ViewNode::text("L"), 0.5, move || {
                p.set(p.get() + 1)
            }),
            ViewNode::gesture(GestureKind::Drag, ViewNode::text("D"), move || {
                g.set(g.get() + 1)
            }),
            ViewNode::simultaneous_gesture(ViewNode::text("S"), move || {
                s.set(s.get() + 1)
            }),
            ViewNode::high_priority_gesture(ViewNode::text("P"), move || {
                hp.set(hp.get() + 1)
            }),
        ]);
        let mut rt = SwiftUIRuntime::new();
        let root = rt.render(&node).unwrap();
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert_eq!(children.len(), 6);
        let (hover, tap, long, drag, sim, pri) = (
            children[0], children[1], children[2], children[3], children[4], children[5],
        );
        // A view without the gesture cannot trigger it.
        assert!(!rt.trigger_tap_gesture(hover));
        assert!(!rt.trigger_hover(tap, true));
        assert_eq!(rt.gesture_kind(drag), Some(GestureKind::Drag));
        assert_eq!(rt.gesture_kind(tap), None);
        assert_eq!(rt.long_press_minimum_duration(long), Some(0.5));
        assert!(rt.trigger_hover(hover, true));
        assert_eq!(rt.hover_state(hover), Some(true));
        assert!(hovered.get());
        assert!(rt.trigger_hover(hover, false));
        assert_eq!(rt.hover_state(hover), Some(false));
        assert_eq!(rt.hover_event_count(), 2);
        for _ in 0..21 {
            assert!(rt.trigger_tap_gesture(tap));
        }
        assert_eq!(rt.tap_gesture_count(), 21);
        assert_eq!(tapped.get(), 21);
        assert!(rt.trigger_long_press(long));
        assert_eq!(rt.long_press_count(), 1);
        assert_eq!(pressed.get(), 1);
        assert!(rt.trigger_gesture(drag));
        assert_eq!(rt.gesture_count(), 1);
        assert_eq!(gestured.get(), 1);
        assert!(rt.trigger_simultaneous_gesture(sim));
        assert_eq!(rt.simultaneous_gesture_count(), 1);
        assert_eq!(simultaneous.get(), 1);
        assert!(rt.trigger_high_priority_gesture(pri));
        assert_eq!(rt.high_priority_gesture_count(), 1);
        assert_eq!(priority.get(), 1);
        // Re-rendering clears the per-render state.
        let _ = rt.render(&node).unwrap();
        assert_eq!(rt.tap_gesture_count(), 0);
        assert_eq!(rt.hover_event_count(), 0);
    }

    #[test]
    fn round_8_layout_and_effect_modifiers_change_the_view() {
        use coregraphics::CGBlendMode;
        let mut rt = SwiftUIRuntime::new();
        // Layout modifiers run on standalone roots: a stack
        // repositions its children after render, so offset and
        // position only survive outside one.
        let sized = rt
            .render(&ViewNode::modified(
                ViewNode::text("Sized"),
                Modifier::Frame {
                    width: Some(100.0),
                    height: Some(50.0),
                    alignment: FrameAlignment::Center,
                },
            ))
            .unwrap();
        let frame = rt.ui.view(sized).unwrap().frame;
        assert_eq!(frame.width(), 100.0);
        assert_eq!(frame.height(), 50.0);
        // Offset shifts the laid-out position (the root is
        // centered in the safe area) by the offset amount.
        let unmoved = rt.render(&ViewNode::text("Moved")).unwrap();
        let unmoved_frame = rt.ui.view(unmoved).unwrap().frame;
        let moved = rt
            .render(&ViewNode::modified(
                ViewNode::text("Moved"),
                Modifier::Offset { x: 10.0, y: 20.0 },
            ))
            .unwrap();
        let moved_frame = rt.ui.view(moved).unwrap().frame;
        assert_eq!(moved_frame.x(), unmoved_frame.x() + 10.0);
        assert_eq!(moved_frame.y(), unmoved_frame.y() + 20.0);
        assert_eq!(moved_frame.width(), unmoved_frame.width());
        // Position centers the content on the point in
        // parent coordinates.
        let placed = rt
            .render(&ViewNode::modified(
                ViewNode::text("Placed"),
                Modifier::Position { x: 5.0, y: 6.0 },
            ))
            .unwrap();
        let placed_frame = rt.ui.view(placed).unwrap().frame;
        let placed_child = rt.ui.view(placed).unwrap().subviews[0];
        let child_frame = rt.ui.view(placed_child).unwrap().frame;
        let center_x = placed_frame.x() + child_frame.x() + child_frame.width() / 2.0;
        let center_y = placed_frame.y() + child_frame.y() + child_frame.height() / 2.0;
        assert!((center_x - 5.0).abs() < 0.01, "center_x {center_x}");
        assert!((center_y - 6.0).abs() < 0.01, "center_y {center_y}");
        // Effect modifiers on a stack of views.
        let node = ViewNode::vstack(vec![
            ViewNode::modified(ViewNode::text("Faded"), Modifier::Opacity(0.5)),
            ViewNode::modified(ViewNode::text("Rounded"), Modifier::CornerRadius(12.0)),
            ViewNode::modified(
                ViewNode::text("Bordered"),
                Modifier::Border {
                    color: CGColor::red(),
                    width: 2.0,
                },
            ),
            ViewNode::modified(ViewNode::text("Off"), Modifier::Disabled(true)),
            ViewNode::modified(
                ViewNode::text("NoHit"),
                Modifier::AllowsHitTesting(false),
            ),
            ViewNode::modified(ViewNode::text("Blurred"), Modifier::Blur(8.0)),
            ViewNode::modified(
                ViewNode::text("Rotated"),
                Modifier::RotationEffect(45.0),
            ),
            ViewNode::modified(ViewNode::text("Scaled"), Modifier::ScaleEffect(2.0)),
            ViewNode::modified(
                ViewNode::text("Fading"),
                Modifier::Transition(TransitionKind::Opacity),
            ),
            ViewNode::modified(
                ViewNode::text("Animated"),
                Modifier::Animation(AnimationKind::EaseInOut(0.3)),
            ),
            ViewNode::modified(
                ViewNode::text("Blended"),
                Modifier::BlendMode(CGBlendMode::Multiply),
            ),
        ]);
        let root = rt.render(&node).unwrap();
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert_eq!(children.len(), 11);
        let (faded, rounded, bordered, off, no_hit, blurred, rotated, scaled, fading, animated, blended) = (
            children[0], children[1], children[2], children[3], children[4], children[5],
            children[6], children[7], children[8], children[9], children[10],
        );
        assert_eq!(rt.opacity_of(faded), Some(0.5));
        assert_eq!(rt.ui.view(faded).unwrap().alpha, 0.5);
        assert_eq!(rt.ui.view(rounded).unwrap().layer.corner_radius, 12.0);
        assert_eq!(rt.ui.view(bordered).unwrap().border_width, 2.0);
        assert_eq!(
            rt.ui.view(bordered).unwrap().border_color,
            Some(CGColor::red())
        );
        assert!(rt.is_disabled(off));
        assert!(!rt.is_disabled(faded));
        assert!(!rt.allows_hit_testing(no_hit));
        assert!(rt.allows_hit_testing(faded));
        assert!(!rt.ui.view(no_hit).unwrap().user_interaction_enabled);
        assert_eq!(rt.blur_of(blurred), Some(8.0));
        assert_eq!(rt.rotation_of(rotated), Some(45.0));
        assert_eq!(rt.scale_of(scaled), Some(2.0));
        assert_eq!(rt.transition_of(fading), Some(&TransitionKind::Opacity));
        assert_eq!(
            rt.animation_of(animated),
            Some(AnimationKind::EaseInOut(0.3))
        );
        assert_eq!(
            rt.modifier_of(blended, |m| matches!(m, Modifier::BlendMode(_))),
            Some(&Modifier::BlendMode(CGBlendMode::Multiply))
        );
        assert_eq!(rt.modifiers_for(faded).len(), 1);
        assert_eq!(rt.animation_of(faded), None);
        assert_eq!(AnimationKind::Linear(0.5).duration(), 0.5);
        assert_eq!(AnimationKind::Default.duration(), 0.35);
        // Re-rendering clears the modifier records, then records
        // them again on the new views.
        let root2 = rt.render(&node).unwrap();
        let children2 = rt
            .ui
            .stacks
            .get(&root2)
            .unwrap()
            .arranged_subviews
            .clone();
        assert_eq!(children2.len(), 11);
        assert_eq!(rt.modifiers_for(children2[0]).len(), 1);
        assert_eq!(rt.opacity_of(children2[0]), Some(0.5));
        assert_eq!(rt.modifiers_for(faded).len(), 0);
    }

    #[test]
    fn on_appear_disappear_and_receive_run() {
        use std::cell::Cell;
        use std::rc::Rc;
        let appeared = Rc::new(Cell::new(0u32));
        let disappeared = Rc::new(Cell::new(0u32));
        let received = Rc::new(Cell::new(0u32));
        let a = appeared.clone();
        let d = disappeared.clone();
        let r = received.clone();
        let node = ViewNode::vstack(vec![
            ViewNode::on_appear(ViewNode::text("A"), move || a.set(a.get() + 1)),
            ViewNode::on_disappear(ViewNode::text("B"), move || d.set(d.get() + 1)),
            ViewNode::on_receive(ViewNode::text("C"), move || r.set(r.get() + 1)),
        ]);
        let mut rt = SwiftUIRuntime::new();
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.appear_count(), 1);
        assert_eq!(appeared.get(), 1);
        assert_eq!(rt.disappear_count(), 0);
        assert_eq!(rt.receive_count(), 0);
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert_eq!(children.len(), 3);
        assert!(rt.trigger_disappear(children[1]));
        assert!(!rt.trigger_disappear(children[0]));
        assert_eq!(rt.disappear_count(), 1);
        assert_eq!(disappeared.get(), 1);
        assert!(rt.send_receive(children[2]));
        assert!(!rt.send_receive(children[0]));
        assert_eq!(rt.receive_count(), 1);
        assert_eq!(received.get(), 1);
    }

    #[test]
    fn environment_object_and_focused_record() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::environment_object(
            "store",
            "Store#1",
            ViewNode::focused("search", ViewNode::text_field("Search")),
        );
        let id = rt.render(&node).unwrap();
        assert_eq!(rt.environment_object("store"), Some("Store#1"));
        assert_eq!(rt.environment_value("store"), Some("Store#1"));
        assert!(!rt.is_focused(id));
        assert!(rt.focus_key("search"));
        assert!(rt.is_focused(id));
        assert!(!rt.focus_key("other"));
    }

    #[test]
    fn keyboard_shortcut_runs_matching_action() {
        use std::cell::Cell;
        use std::rc::Rc;
        let runs = Rc::new(Cell::new(0u32));
        let r = runs.clone();
        let node = ViewNode::keyboard_shortcut(
            "s",
            vec!["command".to_string()],
            ViewNode::text("Save"),
            move || r.set(r.get() + 1),
        );
        let mut rt = SwiftUIRuntime::new();
        rt.render(&node).unwrap();
        assert!(rt.press_shortcut("s", &["command"]));
        assert!(!rt.press_shortcut("s", &[]));
        assert!(!rt.press_shortcut("x", &["command"]));
        assert_eq!(rt.shortcut_count(), 1);
        assert_eq!(runs.get(), 1);
    }

    #[test]
    fn drag_and_drop_hands_payload_over() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::draggable("text:hello", ViewNode::text("Drag me")),
            ViewNode::drop_destination(
                vec!["text".to_string()],
                ViewNode::text("Drop here"),
                |_| {},
            ),
        ]);
        let root = rt.render(&node).unwrap();
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert_eq!(rt.start_drag(children[0]), Some("text:hello".to_string()));
        assert_eq!(
            rt.dragging(),
            Some((children[0], "text:hello".to_string()))
        );
        assert!(rt.drop(children[1], "text:hello"));
        assert!(!rt.drop(children[1], "image:photo.png"));
        assert_eq!(rt.dropped(), &[(children[1], "text:hello".to_string())]);
    }

    #[test]
    fn file_importer_and_exporter_run_actions() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let imported = Rc::new(RefCell::new(String::new()));
        let exported = Rc::new(RefCell::new(String::new()));
        let i = imported.clone();
        let e = exported.clone();
        let node = ViewNode::vstack(vec![
            ViewNode::file_importer(
                vec!["public.plain-text".to_string()],
                ViewNode::text("Import"),
                move |p| *i.borrow_mut() = p,
            ),
            ViewNode::file_exporter(
                "report.txt",
                ViewNode::text("Export"),
                move |p| *e.borrow_mut() = p,
            ),
        ]);
        let mut rt = SwiftUIRuntime::new();
        let root = rt.render(&node).unwrap();
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert!(rt.import_file(children[0], "/tmp/note.txt"));
        assert!(rt.export_file(children[1], "/tmp/report.txt"));
        assert_eq!(rt.imported_files(), &[(children[0], "/tmp/note.txt".to_string())]);
        assert_eq!(rt.exported_files(), &[(children[1], "/tmp/report.txt".to_string())]);
        assert_eq!(imported.borrow().as_str(), "/tmp/note.txt");
        assert_eq!(exported.borrow().as_str(), "/tmp/report.txt");
    }

    #[test]
    fn print_share_open_url_and_auth_session_record() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::print_view(ViewNode::text("Receipt")),
            ViewNode::share("https://example.com/item/42", ViewNode::text("Share")),
            ViewNode::open_url("https://example.com/item/42", ViewNode::text("Open")),
            ViewNode::web_auth_session(
                "https://auth.example.com/login",
                "testapp",
                ViewNode::text("Sign in"),
            ),
        ]);
        let root = rt.render(&node).unwrap();
        let children = rt.ui.stacks.get(&root).unwrap().arranged_subviews.clone();
        assert_eq!(rt.print_jobs(), &[children[0]]);
        assert!(rt.share(children[1]));
        assert_eq!(rt.shared_items(), &["https://example.com/item/42".to_string()]);
        assert_eq!(
            rt.open_url(children[2]),
            Some("https://example.com/item/42".to_string())
        );
        assert_eq!(rt.opened_urls(), &["https://example.com/item/42".to_string()]);
        assert_eq!(
            rt.start_auth_session(children[3]),
            Some("testapp://callback?code=auth-42".to_string())
        );
        assert_eq!(
            rt.auth_results(),
            &[(children[3], "testapp://callback?code=auth-42".to_string())]
        );
        assert!(rt.start_auth_session(children[0]).is_none());
    }


    #[test]
    fn hover_effect_focusable_and_accessibility_hidden_record() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::hover_effect(HoverEffectKind::Lift, ViewNode::text("Lift")),
            ViewNode::hover_effect(HoverEffectKind::Highlight, ViewNode::text("Hi")),
            ViewNode::focusable(ViewNode::text("Field")),
            ViewNode::accessibility_hidden(true, ViewNode::text("Hidden")),
            ViewNode::accessibility_hidden(false, ViewNode::text("Shown")),
        ]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.view(root).unwrap();
        assert_eq!(stack.subviews.len(), 5);
        let (lift, highlight, field, hidden, shown) = (
            stack.subviews[0],
            stack.subviews[1],
            stack.subviews[2],
            stack.subviews[3],
            stack.subviews[4],
        );
        assert_eq!(rt.hover_effect(lift), Some(HoverEffectKind::Lift));
        assert_eq!(rt.hover_effect(highlight), Some(HoverEffectKind::Highlight));
        assert_eq!(rt.hover_effect(field), None);
        assert_eq!(rt.hover_effect_views(), vec![lift, highlight]);
        // A view without a hover effect cannot be hovered.
        assert!(!rt.apply_hover(field));
        assert_eq!(rt.hover_count(), 0);
        for _ in 0..21 {
            assert!(rt.apply_hover(lift));
        }
        assert!(rt.apply_hover(highlight));
        assert_eq!(rt.hover_count(), 22);
        assert_eq!(rt.hovered_views().len(), 22);
        assert_eq!(rt.focusable_views(), &[field]);
        assert!(rt.focused_view().is_none());
        assert!(rt.set_focused_view(field));
        assert_eq!(rt.focused_view(), Some(field));
        assert!(!rt.set_focused_view(lift));
        assert_eq!(rt.focused_view(), Some(field));
        assert_eq!(rt.accessibility_hidden(hidden), Some(true));
        assert_eq!(rt.accessibility_hidden(shown), Some(false));
        assert_eq!(rt.accessibility_hidden(field), None);
        // Re-rendering clears the per-render state.
        let root2 = rt.render(&node).unwrap();
        assert_eq!(rt.hover_count(), 0);
        assert!(rt.focused_view().is_none());
        let _ = root2;
    }

    #[test]
    fn dynamic_type_size_and_color_scheme_set_environment() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::preferred_color_scheme(
            ColorScheme::Dark,
            ViewNode::dynamic_type_size(
                DynamicTypeSize::Accessibility3,
                ViewNode::text("Big"),
            ),
        );
        rt.render(&node).unwrap();
        assert_eq!(rt.preferred_color_scheme(), Some(ColorScheme::Dark));
        assert_eq!(rt.dynamic_type_size(), Some(DynamicTypeSize::Accessibility3));
        assert_eq!(
            rt.environment().color_scheme(),
            Some("dark")
        );
        assert_eq!(
            rt.environment().size_category(),
            Some("accessibilityExtraLarge")
        );
        // The last value rendered wins, and a fresh render
        // clears both.
        let node2 = ViewNode::preferred_color_scheme(
            ColorScheme::Light,
            ViewNode::dynamic_type_size(DynamicTypeSize::XSmall, ViewNode::text("Tiny")),
        );
        rt.render(&node2).unwrap();
        assert_eq!(rt.preferred_color_scheme(), Some(ColorScheme::Light));
        assert_eq!(rt.dynamic_type_size(), Some(DynamicTypeSize::XSmall));
        assert_eq!(rt.environment().color_scheme(), Some("light"));
        assert_eq!(rt.environment().size_category(), Some("xSmall"));
        rt.render(&ViewNode::text("Plain")).unwrap();
        assert_eq!(rt.preferred_color_scheme(), None);
        assert_eq!(rt.dynamic_type_size(), None);
    }

    #[test]
    fn status_and_navigation_bar_hidden_flags_record_last() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::status_bar_hidden(
            true,
            ViewNode::navigation_bar_hidden(
                true,
                ViewNode::navigation_bar_back_button_hidden(true, ViewNode::text("Full")),
            ),
        );
        rt.render(&node).unwrap();
        assert!(rt.status_bar_hidden());
        assert!(rt.navigation_bar_hidden());
        assert!(rt.navigation_bar_back_button_hidden());
        let node2 = ViewNode::status_bar_hidden(
            false,
            ViewNode::navigation_bar_hidden(false, ViewNode::text("Shown")),
        );
        rt.render(&node2).unwrap();
        assert!(!rt.status_bar_hidden());
        assert!(!rt.navigation_bar_hidden());
        assert!(!rt.navigation_bar_back_button_hidden());
    }

    #[test]
    fn presentation_detents_and_background_record_and_select() {
        let mut rt = SwiftUIRuntime::new();
        let detents = vec![
            PresentationDetent::Medium,
            PresentationDetent::Large,
            PresentationDetent::Fraction(0.5),
            PresentationDetent::Height(300.0),
        ];
        let node = ViewNode::presentation_detents(
            detents.clone(),
            ViewNode::presentation_drag_indicator(
                true,
                ViewNode::presentation_background(
                    CGColor::red(),
                    ViewNode::presentation_corner_radius(21.0, ViewNode::text("Sheet")),
                ),
            ),
        );
        let root = rt.render(&node).unwrap();
        let id = root;
        assert_eq!(rt.presentation_detents(id), Some(detents.as_slice()));
        assert_eq!(rt.presentation_drag_indicator(id), Some(true));
        assert_eq!(rt.presentation_background(id), Some(CGColor::red()));
        assert_eq!(rt.presentation_corner_radius(id), Some(21.0));
        assert_eq!(rt.selected_detent(id), None);
        assert!(!rt.select_detent(id, PresentationDetent::Fraction(0.25)));
        assert!(rt.select_detent(id, PresentationDetent::Fraction(0.5)));
        assert_eq!(
            rt.selected_detent(id),
            Some(PresentationDetent::Fraction(0.5))
        );
        assert!(rt.select_detent(id, PresentationDetent::Large));
        assert_eq!(rt.selected_detent(id), Some(PresentationDetent::Large));
        assert_eq!(
            rt.interactive_dismiss_disabled(id),
            None
        );
        // A disabled sheet blocks dismissal for that view only.
        let node2 = ViewNode::interactive_dismiss_disabled(true, ViewNode::text("Locked"));
        let locked = rt.render(&node2).unwrap();
        assert_eq!(rt.interactive_dismiss_disabled(locked), Some(true));
        assert_eq!(rt.presentation_detents(locked), None);
        let node3 = ViewNode::interactive_dismiss_disabled(false, ViewNode::text("Free"));
        let free = rt.render(&node3).unwrap();
        assert_eq!(rt.interactive_dismiss_disabled(free), Some(false));
    }


    #[test]
    fn form_section_foreach_render_rows() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::form(vec![
            ViewNode::section(
                Some("Account"),
                Some("Footer"),
                vec![ViewNode::text("Name"), ViewNode::text("Email")],
            ),
            ViewNode::for_each(vec!["a".to_string(), "b".to_string()], |item| {
                ViewNode::text(&format!("Item {item}"))
            }),
        ]);
        let root = rt.render(&node).unwrap();
        assert_eq!(
            rt.sections(),
            &[(Some("Account".to_string()), Some("Footer".to_string()))]
        );
        assert_eq!(rt.foreach_items(), &["a".to_string(), "b".to_string()]);
        // The texts live in nested stacks: the section stack holds
        // Name and Email, the ForEach stack holds Item a and Item b.
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(stack.arranged_subviews.len(), 2);
        let section_texts = label_texts(&rt, stack.arranged_subviews[0]);
        let foreach_texts = label_texts(&rt, stack.arranged_subviews[1]);
        assert_eq!(
            section_texts,
            vec!["Name".to_string(), "Email".to_string()]
        );
        assert_eq!(
            foreach_texts,
            vec!["Item a".to_string(), "Item b".to_string()]
        );
    }

    #[test]
    fn group_and_divider_render() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::group(vec![ViewNode::text("In group")]),
            ViewNode::divider(),
            ViewNode::text("After"),
        ]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        assert_eq!(stack.arranged_subviews.len(), 3);
        // The group's label is a subview of the group view, not
        // of the root stack.
        let group_id = stack.arranged_subviews[0];
        let group_labels: Vec<String> = rt
            .ui
            .view(group_id)
            .unwrap()
            .subviews
            .iter()
            .filter_map(|id| rt.ui.labels.get(id).map(|l| l.text.clone()))
            .collect();
        assert_eq!(group_labels, vec!["In group".to_string()]);
        assert_eq!(label_texts(&rt, root), vec!["After".to_string()]);
    }

    #[test]
    fn toggle_slider_stepper_picker_date_picker() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::toggle("Airplane", true),
            ViewNode::slider(0.0, 1.0, 0.5),
            ViewNode::stepper(0.0, 10.0, 1.0, 3.0),
            ViewNode::picker(
                vec![vec!["a".to_string(), "b".to_string()]],
                vec![1],
            ),
            ViewNode::date_picker(UIDatePickerMode::Date, 1_700_000_000),
        ]);
        let root = rt.render(&node).unwrap();
        let arranged = rt
            .ui
            .stacks
            .get(&root)
            .unwrap()
            .arranged_subviews
            .clone();
        assert_eq!(arranged.len(), 5);
        let toggle_id = arranged[0];
        assert_eq!(rt.toggle_label(toggle_id), Some("Airplane"));
        assert!(rt.ui.switches.get(&toggle_id).unwrap().on);
        rt.set_toggle(toggle_id, false).unwrap();
        assert!(!rt.ui.switches.get(&toggle_id).unwrap().on);
        let slider_id = arranged[1];
        assert_eq!(rt.ui.sliders.get(&slider_id).unwrap().value, 0.5);
        let stepper_id = arranged[2];
        assert_eq!(rt.ui.steppers.get(&stepper_id).unwrap().value, 3.0);
        let picker_id = arranged[3];
        assert_eq!(
            rt.picker_selections.get(&picker_id),
            Some(&vec!["b".to_string()])
        );
        let date_id = arranged[4];
        assert_eq!(rt.ui.date_pickers.get(&date_id).unwrap().date, 1_700_000_000);
    }

    #[test]
    fn color_picker_secure_field_text_editor_progress() {
        let mut rt = SwiftUIRuntime::new();
        let color = CGColor::new(1.0, 0.0, 0.0, 1.0);
        let node = ViewNode::vstack(vec![
            ViewNode::color_picker(color),
            ViewNode::secure_field("Password", "secret"),
            ViewNode::text_editor("hello"),
            ViewNode::progress_view(Some(0.5)),
            ViewNode::progress_view(None),
        ]);
        let root = rt.render(&node).unwrap();
        let stack = rt.ui.stacks.get(&root).unwrap();
        let color_id = stack.arranged_subviews[0];
        assert_eq!(rt.color_picker_color(color_id), Some(color));
        let secure_id = stack.arranged_subviews[1];
        assert!(rt.is_secure_field(secure_id));
        assert_eq!(rt.ui.text_fields.get(&secure_id).unwrap().text, "secret");
        let editor_id = stack.arranged_subviews[2];
        assert_eq!(rt.ui.text_views.get(&editor_id).unwrap().text, "hello");
        let progress_id = stack.arranged_subviews[3];
        assert_eq!(rt.progress_is_indeterminate(progress_id), Some(false));
        assert_eq!(rt.ui.progress_views.get(&progress_id).unwrap().progress, 0.5);
        let spinner_id = stack.arranged_subviews[4];
        assert_eq!(rt.progress_is_indeterminate(spinner_id), Some(true));
    }

    #[test]
    fn label_link_disclosure_outline() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::label("Settings", Some("gear")),
            ViewNode::link("Apple", "https://apple.com"),
            ViewNode::disclosure_group("More", false, vec![ViewNode::text("Hidden")]),
            ViewNode::outline_group(vec![(
                "Fruits".to_string(),
                vec!["Apple".to_string(), "Pear".to_string()],
            )]),
        ]);
        let root = rt.render(&node).unwrap();
        let arranged = rt
            .ui
            .stacks
            .get(&root)
            .unwrap()
            .arranged_subviews
            .clone();
        let label_id = arranged[0];
        assert_eq!(
            rt.label_system_image(label_id),
            Some(&Some("gear".to_string()))
        );
        let link_id = arranged[1];
        rt.open_link(link_id).unwrap();
        assert_eq!(rt.opened_urls, vec!["https://apple.com".to_string()]);
        let disclosure_id = arranged[2];
        assert_eq!(rt.disclosure_is_expanded(disclosure_id), Some(false));
        assert!(rt.toggle_disclosure(disclosure_id).unwrap());
        assert_eq!(rt.disclosure_is_expanded(disclosure_id), Some(true));
        assert_eq!(
            rt.outline_items(),
            &[(
                "Fruits".to_string(),
                vec!["Apple".to_string(), "Pear".to_string()]
            )]
        );
        let table_id = arranged[3];
        assert_eq!(
            rt.ui.tables.get(&table_id).unwrap().sections,
            vec![vec![
                "Fruits".to_string(),
                "  Apple".to_string(),
                "  Pear".to_string()
            ]]
        );
    }

    #[test]
    fn lazy_stacks_and_grid_and_scroll_reader() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::vstack(vec![
            ViewNode::lazy_vstack(vec![ViewNode::text("A"), ViewNode::text("B")]),
            ViewNode::lazy_hstack(vec![ViewNode::text("C")]),
            ViewNode::lazy_hgrid(
                2,
                vec!["1".to_string(), "2".to_string()],
                CGSize::new(44.0, 44.0),
            ),
            ViewNode::scroll_view_reader(ViewNode::text("Target")),
        ]);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.lazy_stacks().len(), 2);
        let stack = rt.ui.stacks.get(&root).unwrap();
        let grid_id = stack.arranged_subviews[2];
        assert_eq!(
            rt.ui.collections.get(&grid_id).unwrap().sections,
            vec![vec!["1".to_string(), "2".to_string()]]
        );
        let reader_id = stack.arranged_subviews[3];
        assert_eq!(rt.scroll_reader_root, Some(reader_id));
        rt.scroll_reader_to(reader_id).unwrap();
        assert_eq!(rt.scrolled_to(), Some(reader_id));
    }

    #[test]
    fn round_10_shapes_gauge_grid_canvas_async_image() {
        let mut rt = SwiftUIRuntime::new();
        let body = ViewNode::vstack(
            vec![
                ViewNode::rectangle(),
                ViewNode::circle(),
                ViewNode::ellipse(),
                ViewNode::capsule(),
                ViewNode::rounded_rectangle(12.0),
                ViewNode::gauge("Battery", 21.0, 0.0, 42.0),
                ViewNode::grid(vec![
                    vec![ViewNode::text("a"), ViewNode::text("b")],
                    vec![ViewNode::text("c"), ViewNode::text("d")],
                ]),
                ViewNode::canvas(200.0, 100.0),
                ViewNode::async_image("https://example.com/21.png", "loading"),
                ViewNode::empty_view(),
                ViewNode::color_view(CGColor::rgb(1.0, 0.0, 0.0)),
            ],
        );
        let root = rt.render(&body).unwrap();
        let subviews = rt.ui.view(root).unwrap().subviews.clone();
        assert_eq!(subviews.len(), 11);
        assert_eq!(rt.shape_of(subviews[0]), Some("rectangle"));
        assert_eq!(rt.shape_of(subviews[1]), Some("circle"));
        assert_eq!(rt.shape_of(subviews[2]), Some("ellipse"));
        assert_eq!(rt.shape_of(subviews[3]), Some("capsule"));
        assert_eq!(rt.shape_of(subviews[4]), Some("roundedRectangle"));
        assert_eq!(
            rt.ui.view(subviews[4]).unwrap().layer.corner_radius,
            12.0
        );
        assert_eq!(
            rt.gauge_of(subviews[5]),
            Some(&("Battery".to_string(), 21.0, 0.0, 42.0))
        );
        assert_eq!(rt.grid_of(subviews[6]), Some((2, 2)));
        assert_eq!(rt.canvas_of(subviews[7]), Some((200.0, 100.0)));
        assert_eq!(
            rt.async_image_of(subviews[8]),
            Some(&("https://example.com/21.png".to_string(), false))
        );
        assert!(rt.complete_async_image(subviews[8]));
        assert_eq!(
            rt.async_image_of(subviews[8]),
            Some(&("https://example.com/21.png".to_string(), true))
        );
        // The empty view keeps its zero-size laid-out
        // frame: it occupies no space in the stack.
        assert_eq!(
            rt.ui.view(subviews[9]).unwrap().frame.width(),
            0.0
        );
        assert_eq!(
            rt.ui.view(subviews[10]).unwrap().background_color,
            Some(CGColor::rgb(1.0, 0.0, 0.0))
        );
    }

    #[test]
    fn round_10_labeled_content_control_group_timeline_state() {
        let mut rt = SwiftUIRuntime::new();
        let body = ViewNode::vstack(
            vec![
                ViewNode::labeled_content("Score", ViewNode::text("21")),
                ViewNode::control_group(vec![
                    ViewNode::button("A", || {}),
                    ViewNode::button("B", || {}),
                ]),
                ViewNode::timeline_view(1000, ViewNode::text("tick")),
                ViewNode::state_view("count", "21", ViewNode::text("Count: 21")),
            ],
        );
        let root = rt.render(&body).unwrap();
        let subviews = rt.ui.view(root).unwrap().subviews.clone();
        assert_eq!(subviews.len(), 4);
        assert_eq!(rt.labeled_content_of(subviews[0]), Some("Score"));
        assert_eq!(rt.ui.view(subviews[0]).unwrap().subviews.len(), 2);
        assert_eq!(rt.ui.view(subviews[1]).unwrap().subviews.len(), 2);
        assert_eq!(rt.timeline_interval_of(subviews[2]), Some(1000));
        assert_eq!(rt.timeline_ticks_of(subviews[2]), 0);
        assert_eq!(rt.advance_timeline(subviews[2], 2500), 2);
        assert_eq!(rt.timeline_ticks_of(subviews[2]), 2);
        assert_eq!(rt.advance_timeline(subviews[2], 500), 1);
        assert_eq!(rt.timeline_ticks_of(subviews[2]), 3);
        assert_eq!(rt.state("count"), Some("21"));
        rt.set_state("count", "42");
        assert_eq!(rt.state("count"), Some("42"));
        assert_eq!(rt.state_change_count(), 1);
        let _ = rt.update(&body).unwrap();
        assert_eq!(rt.state("count"), Some("42"));
    }

    #[test]
    fn round_10_alert_context_menu_modifiers() {
        let mut rt = SwiftUIRuntime::new();
        let mut styled = ViewNode::text("styled");
        for modifier in [
            Modifier::FontWeight("bold".to_string()),
            Modifier::LineLimit(Some(2)),
            Modifier::MultilineTextAlignment("center".to_string()),
            Modifier::ForegroundStyle("secondary".to_string()),
            Modifier::Tint(CGColor::rgb(0.0, 0.0, 1.0)),
            Modifier::IgnoresSafeArea(true),
            Modifier::ScrollDisabled(true),
            Modifier::TextSelection(true),
            Modifier::Kerning(1.5),
            Modifier::Bold(true),
            Modifier::Italic(true),
            Modifier::Underline(true),
            Modifier::Strikethrough(true),
        ] {
            styled = ViewNode::modified(styled, modifier);
        }
        let body = ViewNode::vstack(
            vec![
                ViewNode::alert(
                    "Delete?",
                    "This cannot be undone.",
                    vec!["Cancel".to_string(), "Delete".to_string()],
                ),
                ViewNode::context_menu(
                    vec!["Copy".to_string(), "Share".to_string()],
                    ViewNode::text("hold me"),
                ),
                styled,
            ],
        );
        let root = rt.render(&body).unwrap();
        let subviews = rt.ui.view(root).unwrap().subviews.clone();
        assert_eq!(subviews.len(), 3);
        assert_eq!(
            rt.alert_of(subviews[0]),
            Some(&(
                "Delete?".to_string(),
                "This cannot be undone.".to_string(),
                vec!["Cancel".to_string(), "Delete".to_string()]
            ))
        );
        assert!(!rt.choose_alert_button(subviews[0], "Nope"));
        assert!(rt.choose_alert_button(subviews[0], "Delete"));
        assert_eq!(rt.alert_choices, vec![(subviews[0], "Delete".to_string())]);
        assert_eq!(
            rt.context_menu_of(subviews[1]),
            Some(["Copy".to_string(), "Share".to_string()].as_slice())
        );
        assert!(!rt.choose_context_menu_item(subviews[1], "Paste"));
        assert!(rt.choose_context_menu_item(subviews[1], "Copy"));
        assert_eq!(
            rt.context_menu_choices,
            vec![(subviews[1], "Copy".to_string())]
        );
        let styled = subviews[2];
        assert_eq!(rt.font_weight_of(styled), Some("bold"));
        assert_eq!(rt.line_limit_of(styled), Some(Some(2)));
        assert_eq!(rt.multiline_text_alignment_of(styled), Some("center"));
        assert_eq!(rt.foreground_style_of(styled), Some("secondary"));
        assert_eq!(rt.tint_of(styled), Some(&CGColor::rgb(0.0, 0.0, 1.0)));
        assert!(rt.ignores_safe_area(styled));
        assert!(rt.is_scroll_disabled(styled));
        assert!(rt.text_selection(styled));
        assert_eq!(rt.kerning_of(styled), Some(1.5));
        assert!(rt.is_bold(styled));
        assert!(rt.is_italic(styled));
        assert!(rt.is_underlined(styled));
        assert!(rt.is_struck_through(styled));
    }

    #[test]
    fn round_10_stack_path_and_environment_keys() {
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::navigation_stack(ViewNode::text("Root"), "Root");
        rt.render(&node).unwrap();
        let nav = rt.nav_controller().expect("stack nav exists");
        rt.push_stack(nav, &ViewNode::text("one"), "One").unwrap();
        rt.push_stack(nav, &ViewNode::text("two"), "Two").unwrap();
        assert_eq!(
            rt.stack_path(nav),
            vec!["Root".to_string(), "One".to_string(), "Two".to_string()]
        );
        let popped = rt.pop_stack(nav).unwrap();
        assert_eq!(popped, Some("Two".to_string()));
        assert_eq!(
            rt.stack_path(nav),
            vec!["Root".to_string(), "One".to_string()]
        );
        rt.set_environment_value("colorScheme", "dark");
        rt.set_environment_value("locale", "en_US");
        let mut keys = rt.environment_keys();
        keys.sort();
        assert_eq!(keys, vec!["colorScheme".to_string(), "locale".to_string()]);
        assert_eq!(rt.environment_value("colorScheme"), Some("dark"));
    }

}

/// Integration proof. AArch64 only: the trampoline is compiled out
/// on x86_64, and this test is excluded there.

#[cfg(all(test, target_arch = "aarch64"))]
mod integration {
    use super::*;
    use combine::PassthroughSubject;
    use darwin_kernel::{DarwinLayer, SIGUSR1};
    use guest_memory::{PROT_READ, RealMapping};
    use javascriptcore::JSContext;
    use native_executor::{enter_guest, GuestState};
    use persistence::{
        Attribute, AttributeType, Entity, ManagedObjectContext, ManagedObjectModel, Value,
    };
    use std::collections::HashMap;
    use test_fixtures::{movz, RET};

    #[test]
    fn chart_workout_model_returns_42() {
        // 1. A chart renders 42 points.
        let mut rt = SwiftUIRuntime::new();
        let marks: Vec<ChartMark> = (0..42)
            .map(|i| ChartMark::bar(&format!("d{i}"), 1.0))
            .collect();
        let root = rt.render(&ViewNode::chart(marks)).unwrap();
        assert_eq!(rt.chart_point_count(root), 42);
        assert_eq!(rt.chart_total(root), 42.0);

        // 2. A workout session burns 21 kcal.
        let mut store = health_ml::HKHealthStore::new();
        let session = store.begin_workout_session("running", 1_000_000);
        store
            .workout_session_mut(session)
            .unwrap()
            .add_energy(21.0);
        let workout = store.end_workout_session(session, 1_001_800).unwrap();
        assert_eq!(workout.total_energy_kcal, 21.0);

        // 3. A two-layer neural network predicts 21.
        let net = health_ml::MLNeuralNetwork::from_text(
            "model: neural\n\
             hidden_weights: 2.0 0.0; 0.0 1.0\n\
             hidden_bias: 0.0 0.0\n\
             output_weights: 1.0 1.0\n\
             output_bias: 0.0\n",
        )
        .unwrap();
        let prediction = net.predict(&[10.0, 1.0]).unwrap();
        assert_eq!(prediction, vec![21.0]);

        assert_eq!(workout.total_energy_kcal as i64 + prediction[0] as i64, 42);
    }

    #[test]
    fn js_promise_geometry_reader_file_mmap_returns_42() {
        // 1. A JavaScript promise resolves to 21.
        let mut ctx = JSContext::new();
        let promise_value = ctx
            .evaluate_async("Promise.resolve(21)")
            .expect("promise resolves");
        let js_number = match promise_value {
            javascriptcore::JSValue::Number(n) => n as i64,
            other => panic!("expected a number, got {other:?}"),
        };
        assert_eq!(js_number, 21);

        // 2. A GeometryReader measures its child in the offered
        // size.
        let mut rt = SwiftUIRuntime::new();
        let node = ViewNode::geometry_reader(ViewNode::text("Measured"), 390.0, 100.0);
        let root = rt.render(&node).unwrap();
        assert_eq!(rt.geometry_size(root), Some(CGSize::new(390.0, 100.0)));
        let label_id = rt.ui.view(root).unwrap().subviews[0];
        assert_eq!(rt.ui.labels[&label_id].text, "Measured");

        // 3. A file-backed mmap reads 21 from a file.
        let dir = std::env::temp_dir().join("ios-runtime-m29-integration");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("answer.bin");
        std::fs::write(&path, [21u8, 0, 0, 0]).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let mapping = RealMapping::new_file_backed(&file, 0, 4, PROT_READ, false).unwrap();
        let file_number = mapping.as_slice()[0] as i64;
        assert_eq!(file_number, 21);
        drop(mapping);
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(js_number + file_number, 42);
    }

    #[test]
    fn navigation_stack_detail_coredata_count_plus_signal_returns_42() {
        // 1. CoreData: 21 notes.
        let model = ManagedObjectModel {
            entities: vec![Entity {
                name: "Note".to_string(),
                attributes: vec![
                    Attribute {
                        name: "title".to_string(),
                        ty: AttributeType::String,
                        optional: false,
                    },
                    Attribute {
                        name: "answer".to_string(),
                        ty: AttributeType::Integer,
                        optional: false,
                    },
                ],
                relationships: vec![],
            }],
        };
        let mut ctx = ManagedObjectContext::new(model);
        for i in 0..21 {
            let mut values = HashMap::new();
            values.insert("title".to_string(), Value::String(format!("note {i}")));
            values.insert("answer".to_string(), Value::Integer(i));
            ctx.insert("Note", values).unwrap();
        }
        let count = ctx.count("Note");
        assert_eq!(count, 21);

        // 2. SwiftUI: a NavigationStack pushes a detail view
        // showing the CoreData count.
        let mut rt = SwiftUIRuntime::new();
        rt.render(&ViewNode::navigation_stack(
            ViewNode::text("Home"),
            "Home",
        ))
        .unwrap();
        let nav = rt.nav_controller().expect("stack nav exists");
        let detail = rt
            .push_stack(nav, &ViewNode::text(&format!("Count: {count}")), "Detail")
            .unwrap();
        assert_eq!(rt.ui.nav_controllers[&nav].depth(), 2);
        assert_eq!(
            rt.stack_path(nav),
            vec!["Home".to_string(), "Detail".to_string()]
        );
        let detail_view = rt.ui.controllers[&detail].view.unwrap();
        assert_eq!(rt.ui.labels[&detail_view].text, "Count: 21");

        // 3. A guest signal handler returns 21: `mov x0, #21; ret`.
        let code = [movz(0, 21), RET];
        let mut bytes = Vec::new();
        for w in code {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        let exec = RealMapping::new_exec(&bytes).unwrap();
        let mut layer = DarwinLayer::new();
        layer
            .install_signal_handler(SIGUSR1, exec.as_ptr() as u64)
            .unwrap();
        let signal_ret = layer.raise_signal(SIGUSR1).unwrap();
        assert_eq!(signal_ret, 21);

        assert_eq!(count as u64 + signal_ret, 42);
    }

    const GUEST_20: &[u8] = &[0x80, 0x02, 0x80, 0xd2, 0xc0, 0x03, 0x5f, 0xd6];

    #[test]
    fn swiftui_counter_plus_combine_returns_42() {
        let counter = State::new(20);
        let published = PassthroughSubject::<i32>::new();
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received2 = received.clone();
        let _c = published.sink(move |v| received2.lock().unwrap().push(v));

        let body = |counter: &State<i32>| {
            ViewNode::vstack(vec![
                ViewNode::text(&format!("Count: {}", counter.get())),
                ViewNode::button("Tap", {
                    let counter = counter.clone();
                    let published = published.clone();
                    move || {
                        counter.set(counter.get() + 1);
                        published.send(counter.get());
                    }
                }),
            ])
        };

        let mut rt = SwiftUIRuntime::new();
        let root = rt.render(&body(&counter)).unwrap();
        let stack = rt.ui.stacks.get(&root).expect("root is a stack");
        assert_eq!(stack.arranged_subviews.len(), 2);
        let texts: Vec<String> = stack
            .arranged_subviews
            .iter()
            .filter_map(|id| rt.ui.labels.get(id).map(|l| l.text.clone()))
            .collect();
        assert_eq!(texts, vec!["Count: 20".to_string()]);

        let button = stack
            .arranged_subviews
            .iter()
            .copied()
            .find(|id| rt.ui.buttons.contains_key(id))
            .unwrap();
        rt.tap_button(button).unwrap();
        rt.tap_button(button).unwrap();
        assert_eq!(counter.get(), 22);
        assert_eq!(*received.lock().unwrap(), vec![21, 22]);

        let root = rt.update(&body(&counter)).unwrap();
        let texts: Vec<String> = rt
            .ui
            .view(root)
            .unwrap()
            .subviews
            .iter()
            .filter_map(|id| rt.ui.labels.get(id).map(|l| l.text.clone()))
            .collect();
        assert_eq!(texts, vec!["Count: 22".to_string()]);
        assert_eq!(*received.lock().unwrap().last().unwrap(), 22);

        let exec = RealMapping::new_exec(GUEST_20).unwrap();
        let stack_mem = RealMapping::new_stack(64 * 1024).unwrap();
        let top = stack_mem.as_ptr() as u64 + stack_mem.len() as u64;
        let mut state = GuestState {
            regs: [0; 31],
            sp: top,
            pc: exec.as_ptr() as u64,
            tpidrro_el0: 0,
            vregs: [0; 8],
        };
        let ret = enter_guest(&mut state).expect("guest code runs");
        assert_eq!(ret + received.lock().unwrap().last().copied().unwrap() as u64, 42);
    }

}
