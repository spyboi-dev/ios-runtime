//! Production HLE dispatch for real guest binaries.
//!
//! The direct bridge (`objc_runtime::direct`) resolves guest calls
//! to (class, selector) pairs; this module routes them to the
//! framework runtimes (UIKit, Foundation, app-environment), owns
//! the C-function implementations behind the `kind::C_FN` stubs,
//! builds the HLE export table the dyld binder resolves imports
//! against, and launches a real IPA end to end: bind, map,
//! register guest classes, run initializers, enter `main`.
//!
//! R2+R3: dispatch routes messages for guest classes (and
//! merged categories) to the guest IMPs through nested guest
//! entry; `UIApplicationMain` instantiates the guest delegate
//! and calls its launch methods in guest code; a guest root
//! view controller drives loadView/viewDidLoad in guest code
//! and its window becomes the renderable window. The state
//! borrow is released around every guest IMP call so reentrant
//! messages from guest code can dispatch.
//!
//! R4: a completed touch press on the guest window delivers
//! each TouchUpInside target/action through dispatch, so the
//! guest handler runs with the button as sender and its
//! updates flow back through HLE.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use app_environment::{ApplicationState, UIApplication};
use coregraphics::CGRect;
use dyld_compat::{apply_dyld_info_fixups, apply_fixups_to_file, nopauth, prepare_image_for_host};
use foundation::{FoundationRuntime, FoundationValue, ObjectId};
use guest_memory::RealMapping;
use ipa_loader::parse_ipa;
use macho_loader::{
    materialize_fixed, ExportGraph, GraphResolution, ImageExports, ImageLoader, ImageNode,
    MachOLoader,
};
use native_executor::{build_entry_state, enter_guest};
use objc_runtime::bridge::{BridgeError, MsgSendArgs, MsgSendResult};
use objc_runtime::direct::{
    kind, stub_for_symbol, BridgeCore, CFnHandler, CachedResolution, DirectBridge,
    DirectDispatcher, DirectGate, GuestReturn, MsgCall,
};
use uikit::{DispatchArg, DispatchValue, UIKitError, UIKitRuntime};

/// Whether `IOS_RUNTIME_TIMING=1` phase timing is on. Read
/// once; timing output goes to stderr as `TIMING ...` lines
/// and into `RealLaunchReport::timing_phases`.
pub(crate) fn timing_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("IOS_RUNTIME_TIMING").is_some())
}

/// Damage-aware present is on unless IOS_RUNTIME_DAMAGE_PRESENT=0
/// selects the legacy full-frame copy.
pub(crate) fn damage_present_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("IOS_RUNTIME_DAMAGE_PRESENT")
            .map(|v| v != "0")
            .unwrap_or(true)
    })
}

/// Launch phase timer: `mark(name)` records the microseconds
/// since the previous mark under `name`. Cheap when timing
/// is off (marks still record; the vec stays tiny).
pub(crate) struct PhaseTimer {
    start: std::time::Instant,
    last: std::time::Instant,
    phases: Vec<(String, u64)>,
}

impl PhaseTimer {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            start: now,
            last: now,
            phases: Vec::new(),
        }
    }

    fn mark(&mut self, name: &str) {
        let now = std::time::Instant::now();
        let us = now.duration_since(self.last).as_micros() as u64;
        self.phases.push((name.to_string(), us));
        if timing_enabled() {
            eprintln!("TIMING phase={name} us={us}");
        }
        self.last = now;
    }

    fn total_us(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }
}

/// Recorded by the `UIApplicationMain` C function.
#[derive(Debug, Clone)]
pub struct MainRecord {
    pub argc: u64,
    pub argv0: Option<String>,
    pub principal_class_name: Option<String>,
    pub delegate_class_name: Option<String>,
}

/// Outcome of launching a real IPA through the direct bridge.
#[derive(Debug, Clone)]
pub struct RealLaunchReport {
    pub bundle_id: String,
    pub delegate_class_name: Option<String>,
    pub principal_class_name: Option<String>,
    pub argc: u64,
    pub argv0: Option<String>,
    pub initializers_found: usize,
    pub initializers_run: usize,
    pub bound_symbols: usize,
    pub unresolved_symbols: Vec<String>,
    /// Classes registered with no dispatch routing; their
    /// selectors return typed unknown-selector errors.
    pub placeholder_classes: Vec<String>,
    pub guest_classes: Vec<String>,
    pub category_count: usize,
    pub unknown_dispatches: Vec<(String, String)>,
    pub traps: Vec<String>,
    pub fatal: Option<String>,
    pub main_return: Option<u64>,
    /// False on hosts that cannot execute guest code (x86_64):
    /// binding and registration ran, execution was skipped.
    pub executed: bool,
    pub dispatch_count: u64,
    pub lifecycle_log: Vec<String>,
    pub log_lines: Vec<String>,
    /// Imports bound to bulk trap stubs (no implementation):
    /// they return zero when called and are counted in
    /// `bulk_trap_hits`.
    pub bulk_bound_symbols: Vec<String>,
    /// Every dispatched (class, selector) with its count,
    /// most-used first. Unimplemented entries are the
    /// worklist for real implementations.
    pub selector_census: Vec<crate::audit::CensusEntry>,
    /// Bulk-trap hits by symbol name, most-hit first.
    pub bulk_trap_hits: Vec<(String, u64)>,
    pub bundle_name: String,
    pub version: String,
    /// Categories whose methods merged into their target class.
    pub categories_merged: usize,
    /// Guest IMP calls executed during the launch (R2).
    pub guest_imp_calls: u64,
    /// The guest delegate was instantiated and its launch
    /// methods ran in guest code.
    pub guest_delegate_instantiated: bool,
    /// The guest app made a window key and visible with a
    /// guest root view controller (R3).
    pub guest_window_present: bool,
    /// Install names of shipped images (embedded frameworks
    /// and dylibs) loaded beside the main executable, in
    /// load order.
    pub shipped_images: Vec<String>,
    /// Symbols bound from shipped images through the export
    /// graph, sorted. These are real guest definitions, not
    /// HLE stubs.
    pub shipped_bound_symbols: Vec<String>,
    /// Shipped images skipped because the binary is
    /// FairPlay-encrypted (nonzero cryptid).
    pub shipped_skipped_images: Vec<String>,
    /// Install names of guest system images loaded from the
    /// guest system image directory, in load order. Empty
    /// when no system image was supplied.
    pub system_images: Vec<String>,
    /// Symbols bound from guest system images through the
    /// export graph, sorted. These definitions are guest
    /// dylib code, not HLE stubs.
    pub system_bound_symbols: Vec<String>,
    /// Guest system images skipped because the binary is
    /// not arm64 (a wrong-architecture dylib in the image,
    /// e.g. an x86_64 overlay): dyld refuses such images,
    /// so their symbols bind as missing.
    pub system_skipped_images: Vec<String>,
    /// Dispatches served by guest IMPs: (class, selector,
    /// count), most-used first. A covered (class, selector)
    /// appears here and not in `host_dispatches`.
    pub guest_imp_dispatches: Vec<(String, String, u64)>,
    /// Dispatches served by host HLE routing: (class,
    /// selector, count), most-used first. Computed as the
    /// successful dispatch log minus guest IMP dispatches.
    pub host_dispatches: Vec<(String, String, u64)>,
    /// Guest paths the libSystem bridge opened during the
    /// launch, in first-open order. The file-access census
    /// for guest code (ICU data, bundles, caches).
    pub guest_open_paths: Vec<String>,
    /// Launch phase timings: (phase, microseconds), in
    /// order. Always recorded; printed when
    /// `IOS_RUNTIME_TIMING` is set.
    pub timing_phases: Vec<(String, u64)>,
    /// Wall microseconds from launch start to report build.
    pub launch_total_us: u64,
    /// Dispatches executed during initializers + guest main
    /// (the `guest_run` phase), for dispatch-rate math.
    pub guest_run_dispatches: u64,
    /// Launch phase timings in microseconds, in run order:
    /// discover_system, graph_build, system_fixup, system_map,
    /// shipped_fixup, shipped_map, main_bind, class_register.
    /// Fixup phases cover bind/rebase application; map phases
    /// cover mapping and materialization for their image set.
    pub launch_phases: Vec<(String, u64)>,
    /// Prebound system-image stats when the fast path ran:
    /// (images, prebound binds, remaining runtime binds).
    /// `None` on the classic bind path.
    pub prebind_stats: Option<(usize, usize, usize)>,
}

pub(crate) struct GroupState {
    pub(crate) count: i64,
    pub(crate) pending_blocks: Vec<u64>,
}

/// Shared runtime state behind the dispatcher and the C-function
/// handler (both hold the same `Rc`).
pub struct HleState {
    pub(crate) uikit: UIKitRuntime,
    pub(crate) foundation: FoundationRuntime,
    /// Sandbox file backing NSUserDefaults persistence.
    pub(crate) defaults_path: Option<std::path::PathBuf>,
    pub(crate) defaults_last_export: String,
    pub(crate) foundation_clock_base: Option<f64>,
    app: UIApplication,
    app_delegate_addr: u64,
    pub(crate) app_window_addr: u64,
    pub(crate) root_controller_addr: u64,
    /// Guest UIWindow address and its mirror window handle
    /// when the guest UIKit dylib owns the window (the host
    /// lookup_object path cannot resolve guest addresses).
    pub(crate) guest_window_addr: u64,
    pub(crate) guest_window_handle: u64,
    /// Guest view kind per guest view address (guest UIKit
    /// mirror dispatch needs the mirror's class).
    pub(crate) guest_view_kinds: HashMap<u64, u64>,
    /// Guest layer address to its host layer id (guest
    /// QuartzCore bridge). View layers use the view id.
    pub(crate) guest_layers: HashMap<u64, u32>,
    pub(crate) media_web: crate::guest_media::MediaWebMap,
    pub(crate) media_players: crate::guest_media::MediaPlayerMap,
    /// Guest Metal registry (devices, buffers,
    /// textures, drawables) behind the Metal bridge.
    pub(crate) metal: crate::guest_metal::MetalState,
    /// XPC connections and the service-side exported
    /// object behind the XPC bridge.
    pub(crate) xpc: crate::guest_xpc::XpcState,
    /// Registered guest display links: address to paused.
    pub(crate) display_links: HashMap<u64, bool>,
    /// Frame pacer: guest commits post here, the presenter
    /// fires vsync per the commit-vsync rule (frame_pacer).
    pub(crate) pacer: crate::frame_pacer::FramePacer,
    /// Guest layer-mutation damage since the last present:
    /// layer frames in window points (x, y, w, h), noted by
    /// the QuartzCore bridge. Drained by each present.
    pub(crate) present_damage_rects: Vec<(f32, f32, f32, f32)>,
    /// A mutation with no usable rect forces full damage.
    pub(crate) present_damage_full: bool,
    /// Guest gesture recognizer address to its host mirror
    /// handle (guest gestures slice).
    pub(crate) guest_gestures: HashMap<u64, u64>,
    /// Guest gesture targets by recognizer address:
    /// (target address, action selector). Kept bridge-side
    /// so delivery runs the delegate gates first.
    pub(crate) guest_gesture_targets: HashMap<u64, Vec<(u64, String)>>,
    /// Guest gesture delegate address by recognizer address.
    pub(crate) guest_gesture_delegates: HashMap<u64, u64>,
    /// Recognizers delivered during the current touch
    /// sequence (simultaneous-recognition gate).
    pub(crate) gesture_fired_this_touch: Vec<u64>,
    /// Mirror handles whose enabled flag the
    /// shouldReceiveTouch gate forced off for this touch.
    pub(crate) gesture_suppressed: Vec<u64>,
    /// Guest recognizers currently in a begun/changed
    /// sequence (shouldBegin already passed).
    pub(crate) gesture_begun: Vec<u64>,
    /// Session start for CACurrentMediaTime.
    pub(crate) media_epoch: std::time::Instant,
    /// Guest view controller address to its UIKit controller
    /// handle: the HLE half of a guest controller.
    guest_controllers: HashMap<u64, u64>,
    /// Guest table/collection cells by mirror view handle:
    /// (table guest address, section, row or item,
    /// is_collection). Touch delivery routes taps on these
    /// mirrors into the guest table's selection entry.
    pub(crate) guest_cells: HashMap<u64, (u64, i64, i64, bool)>,
    /// Classes registered from survey stub images (P3 guest
    /// system image). Their IMPs are census traps, so alloc
    /// keeps host allocation: a stub UIWindow must become a
    /// host window object or no window state ever exists.
    stub_classes: HashSet<String>,
    /// Memoized superclass walks and method type encodings:
    /// dispatch resolves both per message, and the walks are
    /// the hot path under emulation.
    superclass_cache: std::cell::RefCell<HashMap<String, Option<String>>>,
    method_types_cache: std::cell::RefCell<HashMap<(String, String), Option<String>>>,
    /// Guest controllers currently inside loadView/viewDidLoad.
    guest_views_loading: HashSet<u64>,
    /// Guest controllers whose view finished loading.
    guest_views_loaded: HashSet<u64>,
    cf_ids: HashMap<u64, ObjectId>,
    cstr_cache: HashMap<ObjectId, u64>,
    string_constants: HashMap<String, u64>,
    data_constants: HashMap<String, u64>,
    placeholders: HashSet<String>,
    main_record: Option<MainRecord>,
    pub(crate) log_lines: Vec<String>,
    pub(crate) queues: HashMap<i64, u64>,
    pub(crate) groups: HashMap<u64, GroupState>,
    /// libSystem bridge state (heap, fds, pthread, dyld).
    pub(crate) libsys: crate::guest_libsystem::LibSysState,
    /// Nib/storyboard loading state.
    pub(crate) nib: crate::guest_nib::NibState,
    next_generic_handle: u64,
    /// NSData bytes pointers handed to guest code, per object.
    data_ptrs: HashMap<ObjectId, (u64, Vec<u8>)>,
    /// Fast-enumeration mutation counter slots, per collection.
    mutation_slots: HashMap<ObjectId, u64>,
    /// Drained enumerator items for fast enumeration.
    enum_items: HashMap<ObjectId, Vec<ObjectId>>,
    /// Unarchived guest objects: placeholder id to guest addr.
    unarchived_guest: HashMap<ObjectId, u64>,
    /// Live TCP connections for stream tasks and host streams.
    tcp_streams: HashMap<ObjectId, std::net::TcpStream>,
    /// Live WebSocket connections for WebSocket tasks.
    ws_tasks: HashMap<ObjectId, networking::websocket::UrlSessionWebSocketTask>,
    /// The availableStringEncodings array address (0 = unset).
    encodings_addr: u64,
    /// A stable nonzero address standing in for CFRunLoop refs.
    cf_runloop_addr: u64,
    /// NSMutableData mutableBytes slots: object to
    /// (slot address, byte length).
    mutable_data_slots: HashMap<ObjectId, (u64, usize)>,
    /// Guest view address to its UIKit view handle: the HLE
    /// half of a guest view or cell.
    pub(crate) guest_views: HashMap<u64, u64>,
    /// Registered guest cell classes by (table or collection
    /// handle, reuse identifier).
    cell_registrations: HashMap<(u64, String), String>,
    /// Foundation object ids handed to UIKit as opaque
    /// handles, so results convert back to the same objects.
    uikit_foundation_ids: HashSet<u64>,
    /// Foundation paragraph styles mirrored to UIKit aux
    /// handles (and back).
    foundation_paragraph_styles: HashMap<ObjectId, u64>,
    /// CGContext tokens handed to guest code.
    cg_contexts: HashMap<u64, CgContextSlot>,
    next_cg_token: u64,
    /// Per-context text state for CGContext text drawing:
    /// token to (font handle, font size).
    cg_text: HashMap<u64, (u64, f32)>,
    /// Tracked fill/stroke colors and alpha per CG token.
    cg_colors: HashMap<u64, (coregraphics::CGColor, coregraphics::CGColor, f32)>,
    /// Color-space model per context token.
    cg_color_space: HashMap<u64, u64>,
    /// Shadow per context token: offset, blur, color.
    cg_shadow: HashMap<u64, ((f32, f32), f32, coregraphics::CGColor)>,
    /// Flattened path points per context token.
    cg_path_points: HashMap<u64, Vec<Vec<coregraphics::CGPoint>>>,
    /// Current point per context token.
    cg_current_point: HashMap<u64, coregraphics::CGPoint>,
    /// Text position per context token.
    cg_text_position: HashMap<u64, coregraphics::CGPoint>,
    /// Guest component buffers for CGColorGetComponents.
    cg_color_components: HashMap<u64, u64>,
    /// Data provider bytes per token.
    cg_data_providers: HashMap<u64, Vec<u8>>,
    /// Guest pixel buffers for bitmap contexts.
    cg_bitmap_data: HashMap<u64, u64>,
    /// Gradient stops per token.
    cg_gradients: HashMap<u64, Vec<(f32, coregraphics::CGColor)>>,
    /// UIGraphicsPushContext stack of tokens.
    cg_push_stack: Vec<u64>,
    /// The guest NSMutableData receiving PDF output, 0 = none.
    pdf_data_target: u64,
    /// Guest UIApplication principal object, 0 = host app.
    app_object_addr: u64,
    /// NSPrincipalClass from the bundle Info.plist.
    principal_class_name: Option<String>,
    /// Reentrancy guard for the UIKit event drain.
    uikit_draining: bool,
    /// Logical touch clock in milliseconds.
    clock_ms: u64,
    /// The in-flight touch sequence, when a finger is down.
    touch_state: Option<BridgeTouch>,
}

/// A CGContext behind a guest token.
enum CgContextSlot {
    /// Index into the UIKit graphics stack.
    Stack(usize),
    /// The current PDF page context.
    PdfCurrent,
    /// A context owned by the token (CGBitmapContextCreate).
    Owned(coregraphics::CGContext),
}

impl PartialEq for CgContextSlot {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CgContextSlot::Stack(a), CgContextSlot::Stack(b)) => a == b,
            (CgContextSlot::PdfCurrent, CgContextSlot::PdfCurrent) => true,
            _ => false,
        }
    }
}

/// One in-flight touch sequence on the guest window.
struct BridgeTouch {
    hit_view: uikit::ViewId,
    start: (f32, f32),
    last: (f32, f32),
    start_ms: u64,
    scroll_view: Option<uikit::ViewId>,
    touch_handle: u64,
    gesture_cancelled_control: bool,
    control_view: Option<uikit::ViewId>,
    /// (table or collection, section, row, is_collection).
    cell_ref: Option<(uikit::ViewId, usize, usize, bool)>,
    /// Guest table/collection cell under the touch:
    /// (table guest address, section, row or item,
    /// is_collection).
    guest_cell: Option<(u64, i64, i64, bool)>,
    bar: Option<(uikit::ViewId, BarTap)>,
    alert: Option<(uikit::ControllerId, u64)>,
    scroll_started: bool,
    last_ms: u64,
}

impl HleState {
    /// Monotonic nanoseconds since session start: the
    /// pacer's clock (grid anchor 0 = session start).
    pub(crate) fn now_ns(&self) -> u64 {
        self.media_epoch.elapsed().as_nanos() as u64
    }

    fn new() -> Self {
        Self {
            uikit: UIKitRuntime::new(),
            foundation: FoundationRuntime::new(),
            defaults_path: None,
            defaults_last_export: String::new(),
            foundation_clock_base: None,
            app: UIApplication::new(),
            app_delegate_addr: 0,
            app_window_addr: 0,
            root_controller_addr: 0,
            guest_window_addr: 0,
            guest_window_handle: 0,
            guest_view_kinds: HashMap::new(),
            guest_gestures: HashMap::new(),
            guest_gesture_targets: HashMap::new(),
            guest_gesture_delegates: HashMap::new(),
            gesture_fired_this_touch: Vec::new(),
            gesture_suppressed: Vec::new(),
            gesture_begun: Vec::new(),
            guest_layers: HashMap::new(),
            media_web: HashMap::new(),
            media_players: HashMap::new(),
            metal: crate::guest_metal::MetalState::default(),
            xpc: crate::guest_xpc::XpcState::default(),
            display_links: HashMap::new(),
            pacer: crate::frame_pacer::FramePacer::new(
                crate::frame_pacer::PacerMode::from_env(),
                0,
            ),
            present_damage_rects: Vec::new(),
            present_damage_full: false,
            media_epoch: std::time::Instant::now(),
            guest_controllers: HashMap::new(),
            guest_cells: HashMap::new(),
            stub_classes: HashSet::new(),
            superclass_cache: std::cell::RefCell::new(HashMap::new()),
            method_types_cache: std::cell::RefCell::new(HashMap::new()),
            guest_views_loading: HashSet::new(),
            guest_views_loaded: HashSet::new(),
            cf_ids: HashMap::new(),
            cstr_cache: HashMap::new(),
            string_constants: HashMap::new(),
            data_constants: HashMap::new(),
            placeholders: HashSet::new(),
            main_record: None,
            log_lines: Vec::new(),
            queues: HashMap::new(),
            groups: HashMap::new(),
            libsys: crate::guest_libsystem::LibSysState::new(),
            nib: crate::guest_nib::NibState::default(),
            next_generic_handle: 1000,
            data_ptrs: HashMap::new(),
            mutation_slots: HashMap::new(),
            enum_items: HashMap::new(),
            unarchived_guest: HashMap::new(),
            tcp_streams: HashMap::new(),
            ws_tasks: HashMap::new(),
            encodings_addr: 0,
            cf_runloop_addr: 0,
            mutable_data_slots: HashMap::new(),
            guest_views: HashMap::new(),
            cell_registrations: HashMap::new(),
            uikit_foundation_ids: HashSet::new(),
            foundation_paragraph_styles: HashMap::new(),
            cg_contexts: HashMap::new(),
            next_cg_token: 0xC600_0000,
            cg_text: HashMap::new(),
            cg_colors: HashMap::new(),
            cg_color_space: HashMap::new(),
            cg_shadow: HashMap::new(),
            cg_path_points: HashMap::new(),
            cg_current_point: HashMap::new(),
            cg_text_position: HashMap::new(),
            cg_color_components: HashMap::new(),
            cg_data_providers: HashMap::new(),
            cg_bitmap_data: HashMap::new(),
            cg_gradients: HashMap::new(),
            cg_push_stack: Vec::new(),
            pdf_data_target: 0,
            app_object_addr: 0,
            principal_class_name: None,
            uikit_draining: false,
            clock_ms: 0,
            touch_state: None,
        }
    }

    fn is_uikit_class(&self, name: &str) -> bool {
        self.uikit.objc.class_id(name).is_some()
    }

    fn is_foundation_class(&self, name: &str) -> bool {
        self.foundation.objc.class_id(name).is_some()
    }

    /// Whether dispatch routing exists for this class (registry
    /// membership or a hand-written route). Unrouted classes are
    /// placeholders: registered, dispatching to typed errors.
    fn is_routed(&self, name: &str) -> bool {
        self.is_uikit_class(name)
            || self.is_foundation_class(name)
            || matches!(
                name,
                "NSObject" | "UIResponder" | "UIApplication" | "NSUserDefaults" | "NSValue"
            )
    }

    /// Materialize a known class (routed or registry) on
    /// first lookup, with its superclass chain. The registry
    /// surface registers lazily through here instead of all
    /// 7,225 classes at launch; unknown names stay unknown
    /// so `objc_getClass` keeps returning nil for them.
    fn ensure_class(&mut self, core: &mut BridgeCore, name: &str) -> u64 {
        if let Some(addr) = core.class_object(name) {
            return addr;
        }
        if !self.is_routed(name) && !api_registry::is_registered_class(name) {
            return 0;
        }
        let addr = core.register_hle_class_chain(name, &|c| self.superclass_of(c));
        if !self.is_routed(name) {
            self.placeholders.insert(name.to_string());
        }
        addr
    }

    fn superclass_of(&self, name: &str) -> Option<String> {
        if let Some(cached) = self.superclass_cache.borrow().get(name) {
            return cached.clone();
        }
        let result = self.superclass_of_uncached(name);
        self.superclass_cache
            .borrow_mut()
            .insert(name.to_string(), result.clone());
        result
    }

    fn superclass_of_uncached(&self, name: &str) -> Option<String> {
        if name == "NSObject" {
            return None;
        }
        for registry in [&self.uikit.objc, &self.foundation.objc] {
            if let Some(class) = registry.class_id(name).and_then(|id| registry.class(id)) {
                if let Some(superclass) = &class.superclass {
                    return Some(superclass.clone());
                }
            }
        }
        // The API registry names the real superclass for the
        // full SDK surface, so placeholder classes keep their
        // true hierarchy (WKWebView is a UIView, and so on).
        if let Some(superclass) = api_registry::class_superclass(name) {
            return Some(superclass.to_string());
        }
        Some(static_superclass(name).unwrap_or("NSObject").to_string())
    }

    /// Foundation object id for a guest object address: bridge
    /// objects map to their handle; CF constant strings intern
    /// into Foundation on demand.
    pub(crate) fn foundation_id_of(
        &mut self,
        core: &mut BridgeCore,
        addr: u64,
    ) -> Option<ObjectId> {
        if addr == 0 {
            return None;
        }
        if let Some(value) = core.cf_string_value(addr) {
            if let Some(&id) = self.cf_ids.get(&addr) {
                return Some(id);
            }
            let id = self.foundation.nsstring(&value);
            self.cf_ids.insert(addr, id);
            return Some(id);
        }
        let (class, handle) = core.lookup_object(addr)?;
        if self.is_foundation_class(&class) {
            return Some(ObjectId(handle));
        }
        // Foundation-internal objects the bridge creates under
        // non-registry class names (undo proxies, auth
        // challenge senders) route by object identity.
        if matches!(
            class.as_str(),
            "NSUndoManagerProxy" | "NSURLAuthenticationChallengeSender"
        ) && self.foundation.has_object(ObjectId(handle))
        {
            return Some(ObjectId(handle));
        }
        None
    }

    /// The Foundation id for any guest object address: bridge
    /// Foundation objects map to their handle; guest and UIKit
    /// objects become External stand-ins so Foundation code
    /// can hold and compare them. None only for nil.
    fn foundation_id_or_external(
        &mut self,
        core: &mut BridgeCore,
        addr: u64,
    ) -> Option<ObjectId> {
        if addr == 0 {
            return None;
        }
        if let Some(id) = self.foundation_id_of(core, addr) {
            return Some(id);
        }
        let class = match core.lookup_object(addr) {
            Some((class, _)) => class,
            None => match core.resolve_receiver(addr) {
                Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
                    class
                }
                Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => name,
                _ => "NSObject".to_string(),
            },
        };
        Some(self.foundation.external_object(addr, &class))
    }

    /// String contents of a guest NSString/CF-string address.
    pub(crate) fn nsstring_value_of(&mut self, core: &mut BridgeCore, addr: u64) -> Option<String> {
        if addr == 0 {
            return None;
        }
        if let Some(value) = core.cf_string_value(addr) {
            return Some(value);
        }
        if let Some(value) = guest_string_value(core, addr) {
            return Some(value);
        }
        let (class, handle) = core.lookup_object(addr)?;
        if class == "NSString" || class == "NSMutableString" {
            self.foundation.nsstring_value(ObjectId(handle))
        } else {
            None
        }
    }

    /// Guest address of a Foundation object result. External
    /// stand-ins return their guest address (identity holds);
    /// addr-0 externals are class objects; unarchived guest
    /// placeholders return the guest object built for them.
    pub(crate) fn object_result(&mut self, core: &mut BridgeCore, id: ObjectId) -> MsgSendResult {
        if let Some(&addr) = self.unarchived_guest.get(&id) {
            return MsgSendResult::Value(addr);
        }
        if let Some(addr) = self.foundation.external_addr(id) {
            if addr != 0 {
                return MsgSendResult::Value(addr);
            }
            let class = self
                .foundation
                .object_class_name(id)
                .unwrap_or_else(|_| "NSObject".to_string());
            return MsgSendResult::Value(core.class_object(&class).unwrap_or(0));
        }
        let class = self
            .foundation
            .object_class_name(id)
            .unwrap_or_else(|_| "NSObject".to_string());
        MsgSendResult::Object {
            class,
            handle: id.0,
        }
    }

    /// The guest address a Foundation object result refers to.
    fn addr_of(&mut self, core: &mut BridgeCore, id: ObjectId) -> u64 {
        let result = self.object_result(core, id);
        result_addr(core, &result)
    }

    /// Guest C-string address for a Foundation string (UTF8String).
    fn cstr_addr(&mut self, core: &mut BridgeCore, id: ObjectId) -> u64 {
        if let Some(&addr) = self.cstr_cache.get(&id) {
            return addr;
        }
        let value = self.foundation.nsstring_value(id).unwrap_or_default();
        let mut bytes = value.into_bytes();
        bytes.push(0);
        let addr = core.data_slot(&bytes);
        self.cstr_cache.insert(id, addr);
        addr
    }
}

/// Superclasses for classes outside the two registries (and
/// corrections where a registry records none).
fn static_superclass(name: &str) -> Option<&'static str> {
    Some(match name {
        "UIResponder" => "NSObject",
        "UIApplication" => "UIResponder",
        "UIView" => "UIResponder",
        "UIViewController" => "UIResponder",
        "UIWindow" => "UIView",
        "UIControl" => "UIView",
        "UIButton" => "UIControl",
        "UILabel" => "UIView",
        "UIScreen" => "NSObject",
        "UIColor" => "NSObject",
        "UIFont" => "NSObject",
        "NSString" => "NSObject",
        "NSMutableString" => "NSString",
        "NSValue" => "NSObject",
        "NSNumber" => "NSValue",
        "NSArray" => "NSObject",
        "NSMutableArray" => "NSArray",
        "NSDictionary" => "NSObject",
        "NSMutableDictionary" => "NSDictionary",
        "NSDate" => "NSObject",
        "NSURL" => "NSObject",
        "NSData" => "NSObject",
        "NSMutableData" => "NSData",
        "NSUserDefaults" => "NSObject",
        "NSNull" => "NSObject",
        "NSError" => "NSObject",
        "NSNotificationCenter" => "NSObject",
        "NSTimer" => "NSObject",
        "NSProcessInfo" => "NSObject",
        "NSFileManager" => "NSObject",
        "NSCache" => "NSObject",
        "NSCharacterSet" => "NSObject",
        "NSMutableCharacterSet" => "NSCharacterSet",
        "NSAttributedString" => "NSObject",
        "NSMutableAttributedString" => "NSAttributedString",
        "NSParagraphStyle" => "NSObject",
        "NSMutableParagraphStyle" => "NSParagraphStyle",
        "NSRegularExpression" => "NSObject",
        "NSJSONSerialization" => "NSObject",
        "NSURLSession" => "NSObject",
        "NSURLSessionConfiguration" => "NSObject",
        "NSURLRequest" => "NSObject",
        "NSMutableURLRequest" => "NSURLRequest",
        "NSURLComponents" => "NSObject",
        "NSURLQueryItem" => "NSObject",
        "NSURLSessionTask" => "NSObject",
        "NSURLSessionDataTask" => "NSURLSessionTask",
        "NSPredicate" => "NSObject",
        "NSIndexPath" => "NSObject",
        "NSBundle" => "NSObject",
        "NSLocale" => "NSObject",
        "NSTimeZone" => "NSObject",
        "NSCalendar" => "NSObject",
        "NSFormatter" => "NSObject",
        "NSDateFormatter" => "NSFormatter",
        "NSNumberFormatter" => "NSFormatter",
        "NSUUID" => "NSObject",
        "NSRunLoop" => "NSObject",
        "NSThread" => "NSObject",
        "NSOperationQueue" => "NSObject",
        "NSUserActivity" => "NSObject",
        "AVAudioSession" => "NSObject",
        "AVPlayer" => "NSObject",
        "AVPlayerItem" => "NSObject",
        "AVAsset" => "NSObject",
        "AVPlayerViewController" => "UIViewController",
        "WKWebView" => "UIView",
        "WKWebViewConfiguration" => "NSObject",
        "WKNavigation" => "NSObject",
        "WKUserContentController" => "NSObject",
        "WKPreferences" => "NSObject",
        "WKWebpagePreferences" => "NSObject",
        "CALayer" => "NSObject",
        "CAGradientLayer" => "CALayer",
        "CAAnimation" => "NSObject",
        "CABasicAnimation" => "CAAnimation",
        "UIImage" => "NSObject",
        "NSLayoutConstraint" => "NSObject",
        "UIVisualEffect" => "NSObject",
        "UIBlurEffect" => "UIVisualEffect",
        "UICollectionViewCell" => "UIView",
        "UITableViewCell" => "UIView",
        "UICollectionViewLayout" => "NSObject",
        "UICollectionViewFlowLayout" => "UICollectionViewLayout",
        "UINavigationBarAppearance" => "NSObject",
        "UIFeedbackGenerator" => "NSObject",
        "UISelectionFeedbackGenerator" => "UIFeedbackGenerator",
        "UIImpactFeedbackGenerator" => "UIFeedbackGenerator",
        "UINotificationFeedbackGenerator" => "UIFeedbackGenerator",
        "UIAlertAction" => "NSObject",
        "UIAlertController" => "UIViewController",
        "UINavigationController" => "UIViewController",
        "UITabBarController" => "UIViewController",
        "UIScrollView" => "UIView",
        "UITableView" => "UIScrollView",
        "UICollectionView" => "UIScrollView",
        "UITextField" => "UIControl",
        "UITextView" => "UIScrollView",
        "UISwitch" => "UIControl",
        "UISlider" => "UIControl",
        "UISegmentedControl" => "UIControl",
        "UIPageControl" => "UIControl",
        "UIStepper" => "UIControl",
        "UIDatePicker" => "UIControl",
        "UIStackView" => "UIView",
        "UIImageView" => "UIView",
        "UIActivityIndicatorView" => "UIView",
        "UIProgressView" => "UIView",
        "UIPickerView" => "UIView",
        "UISearchBar" => "UIView",
        "UIToolbar" => "UIView",
        "UINavigationBar" => "UIView",
        "UITabBar" => "UIView",
        "UIBarButtonItem" => "NSObject",
        "UITabBarItem" => "NSObject",
        "UILayoutGuide" => "NSObject",
        "UIGestureRecognizer" => "NSObject",
        "UITapGestureRecognizer" => "UIGestureRecognizer",
        "UIPanGestureRecognizer" => "UIGestureRecognizer",
        "UIScene" => "NSObject",
        "UIWindowScene" => "UIScene",
        "UIDevice" => "NSObject",
        "UIPasteboard" => "NSObject",
        "UIMenu" => "NSObject",
        "UIAction" => "NSObject",
        _ => return None,
    })
}

/// Parse the variadic arguments of a format call. Darwin arm64
/// passes variadic arguments on the stack in 8-byte slots,
/// doubles included; `stack` holds those slots.
fn parse_format_args(
    core: &mut BridgeCore,
    state: &mut HleState,
    fmt: &str,
    stack: &[u64; 8],
) -> Vec<FoundationValue> {
    let mut values = Vec::new();
    let mut slot = 0usize;
    let next = |slot: &mut usize| -> u64 {
        let value = stack.get(*slot).copied().unwrap_or(0);
        *slot += 1;
        value
    };
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            continue;
        }
        // Flags, width (possibly `*`), precision, length.
        let mut long = false;
        loop {
            match chars.peek() {
                Some('%') => {
                    chars.next();
                    break;
                }
                Some('*') => {
                    chars.next();
                    let width = next(&mut slot);
                    values.push(FoundationValue::Int(width as i32 as i64));
                }
                Some(&f) if "-+ #0123456789.".contains(f) => {
                    chars.next();
                }
                Some('l') => {
                    chars.next();
                    long = true;
                }
                Some(&f) if "hqztj".contains(f) => {
                    chars.next();
                }
                _ => break,
            }
        }
        let Some(spec) = chars.next() else { break };
        match spec {
            '%' => {}
            '@' => {
                let addr = next(&mut slot);
                match state.foundation_id_of(core, addr) {
                    Some(id) => values.push(FoundationValue::Object(id)),
                    None => values.push(FoundationValue::String(
                        state
                            .nsstring_value_of(core, addr)
                            .unwrap_or_else(|| format!("<0x{addr:x}>")),
                    )),
                }
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' => {
                let bits = next(&mut slot);
                values.push(FoundationValue::Double(f64::from_bits(bits)));
            }
            'd' | 'i' => {
                let raw = next(&mut slot);
                let value = if long {
                    raw as i64
                } else {
                    raw as i32 as i64
                };
                values.push(FoundationValue::Int(value));
            }
            'u' | 'x' | 'X' | 'o' => {
                let raw = next(&mut slot);
                let value = if long {
                    raw as i64
                } else {
                    raw as u32 as i64
                };
                values.push(FoundationValue::Int(value));
            }
            's' => {
                let addr = next(&mut slot);
                values.push(FoundationValue::String(
                    core.read_cstr(addr).unwrap_or_default(),
                ));
            }
            'c' | 'C' => {
                let raw = next(&mut slot);
                values.push(FoundationValue::Int((raw & 0xff) as i64));
            }
            'p' => {
                let raw = next(&mut slot);
                values.push(FoundationValue::Int(raw as i64));
            }
            _ => {}
        }
    }
    values
}

fn unknown_selector(class: &str, selector: &str) -> BridgeError {
    BridgeError::UnknownSelector {
        class: class.to_string(),
        selector: selector.to_string(),
    }
}

/// NSObject-level selectors handled for every receiver.
const BASICS: &[&str] = &[
    "class",
    "superclass",
    "alloc",
    "new",
    "init",
    "dealloc",
    "retain",
    "release",
    "autorelease",
    "retainCount",
    "copy",
    "mutableCopy",
    "description",
    "hash",
    "isEqual:",
    "respondsToSelector:",
    "isKindOfClass:",
    "isMemberOfClass:",
    "conformsToProtocol:",
    "performSelector:",
    "performSelector:withObject:",
    "performSelector:withObject:withObject:",
    "isProxy",
    "zone",
];

/// Extra selectors the dispatcher implements for Foundation
/// classes beyond the foundation registry's method list.
fn foundation_extra(class: &str, selector: &str) -> bool {
    matches!(
        (class, selector),
        ("NSString", "UTF8String")
            | ("NSString", "doubleValue")
            | ("NSString", "floatValue")
            | ("NSString", "intValue")
            | ("NSString", "integerValue")
            | ("NSString", "boolValue")
            | ("NSString", "initWithString:")
            | ("NSString", "initWithFormat:")
            | ("NSString", "stringWithString:")
            | ("NSMutableString", "UTF8String")
            | ("NSMutableString", "initWithString:")
            | ("NSMutableString", "initWithFormat:")
            | ("NSNumber", "numberWithInt:")
            | ("NSNumber", "numberWithLong:")
            | ("NSNumber", "numberWithInteger:")
            | ("NSNumber", "numberWithBool:")
            | ("NSNumber", "numberWithFloat:")
            | ("NSNumber", "initWithDouble:")
            | ("NSNumber", "initWithInt:")
            | ("NSNumber", "initWithBool:")
            | ("NSNumber", "initWithFloat:")
            | ("NSNumber", "integerValue")
            | ("NSNumber", "floatValue")
            | ("NSArray", "array")
            | ("NSArray", "arrayWithObject:")
            | ("NSArray", "arrayWithObjects:")
            | ("NSArray", "initWithObjects:")
            | ("NSMutableArray", "array")
            | ("NSDictionary", "dictionary")
            | ("NSDate", "date")
            | ("NSDate", "dateWithTimeIntervalSince1970:")
            | ("NSDate", "timeIntervalSince1970")
            | ("NSDate", "timeIntervalSinceNow")
            | ("NSURL", "URLWithString:")
    )
}

pub struct HleDispatcher {
    state: Rc<RefCell<HleState>>,
}

impl DirectDispatcher for HleDispatcher {
    fn dispatch(
        &mut self,
        core: &mut BridgeCore,
        call: &MsgCall,
    ) -> Result<MsgSendResult, BridgeError> {
        dispatch_call(&self.state, core, call)
    }

    fn dealloc(&mut self, _core: &mut BridgeCore, _class: &str, _handle: u64) {
        // Host objects stay in their runtime maps; the bridge
        // mapping is already dropped. Removing views from the
        // hierarchy on dealloc is R2 work.
    }

    fn ensure_class(&mut self, core: &mut BridgeCore, name: &str) -> u64 {
        self.state.borrow_mut().ensure_class(core, name)
    }
}

/// Dispatch one message. The state borrow is taken per chain
/// step and released around guest IMP calls, so guest code
/// that sends messages reenters dispatch safely. Chain order
/// per class: guest IMP (the class's own methods and merged
/// categories), then HLE routing; the NSObject basics run at
/// the NSObject step so guest overrides win.
pub(crate) fn dispatch_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    // Life line: the parent process is gone and the
    // watcher requested a clean stop. Refusing the next
    // dispatch unwinds guest work at a bridge boundary
    // instead of running on without a parent; the
    // watcher's hard exit covers guest code that never
    // reaches a dispatch.
    if crate::lifeline::life_stop_requested() {
        return Err(BridgeError::Dispatch(
            "life line closed: parent gone, guest session stopping".into(),
        ));
    }
    // XPC proxy messages cross the channel to the service
    // process; NSObject basics stay on the normal chain.
    if crate::guest_xpc::is_proxy_call(cell, call) {
        return crate::guest_xpc::proxy_dispatch(cell, core, call);
    }
    // alloc and new allocate the receiver class; they are not
    // chain-dispatched. A guest alloc/new IMP still wins.
    if call.is_class_method && (call.selector == "alloc" || call.selector == "new") {
        if let Some((imp, types)) = core
            .guest_imp(&call.class, &call.selector, true)
            .map(|m| (m.imp, m.types.clone()))
        {
            return call_guest_imp(core, call, imp, &types);
        }
        if call.selector == "alloc" {
            return alloc_dispatch(cell, core, call);
        }
        // new = alloc + init through dispatch, so a guest init
        // IMP runs.
        let alloc_call = MsgCall {
            class: call.class.clone(),
            is_class_method: true,
            object: None,
            object_addr: call.object_addr,
            selector: "alloc".to_string(),
            args: call.args.clone(),
            super_class: None,
            stret_dest: 0,
        };
        let allocated = dispatch_call(cell, core, &alloc_call)?;
        let addr = result_addr(core, &allocated);
        if addr == 0 {
            return Ok(MsgSendResult::Value(0));
        }
        let init_call = MsgCall {
            class: call.class.clone(),
            is_class_method: false,
            object: object_of_result(&allocated),
            object_addr: addr,
            selector: "init".to_string(),
            args: call.args.clone(),
            super_class: None,
            stret_dest: 0,
        };
        return dispatch_call(cell, core, &init_call);
    }

    // Guest view-controller lifecycle: view loading and window
    // rooting drive guest code before the chain walk.
    if !call.is_class_method {
        if call.selector == "loadView" && is_guest_controller(core, call) {
            drive_guest_view_load(cell, core, call.object_addr)?;
            return Ok(MsgSendResult::Void);
        }
        if call.selector == "view" && is_guest_controller(core, call) {
            drive_guest_view_load(cell, core, call.object_addr)?;
        }
        // Container ancestry lives host-side while nav/tab
        // containers are host objects: resolve it through
        // the host hierarchy instead of the guest parent
        // ivars, which host containment never writes. Guest
        // containers (guest UIKit slice 2) maintain guest
        // parent ivars themselves, so a guest IMP for the
        // selector wins over this interception.
        if matches!(
            call.selector.as_str(),
            "navigationController" | "tabBarController" | "splitViewController"
                | "parentViewController"
        ) && is_guest_controller(core, call)
            && core
                .guest_imp(&call.class, &call.selector, false)
                .is_none()
        {
            if let Some(result) = guest_container_ancestor(cell, core, call) {
                return Ok(result);
            }
        }
        // A guest UIWindow (guest UIKit dylib) serves these
        // itself and bridges presentation to the host mirror;
        // the host special cases below are for bridge-object
        // windows only.
        if call.selector == "setRootViewController:" && call.class == "UIWindow"
            && !is_guest_receiver(core, call)
        {
            if let Some(result) = set_root_view_controller(cell, core, call)? {
                return Ok(result);
            }
        }
        if call.selector == "makeKeyAndVisible" && call.class == "UIWindow"
            && !is_guest_receiver(core, call)
        {
            return make_key_and_visible(cell, core, call);
        }
    }

    let start = call
        .super_class
        .clone()
        .unwrap_or_else(|| call.class.clone());
    // Real guest IMPs read guest ivar layout, so they run
    // only on guest receivers. A bridge object (host
    // NSString from currentTitle, say) keeps host routing
    // even when a guest dylib implements its class.
    let bridge_receiver = !call.is_class_method && core.lookup_object(call.object_addr).is_some();
    // Memoized resolution: repeat (class, selector) pairs
    // skip the chain walks below. The method epoch guards
    // the cache against class/category/IMP changes; a host
    // hint that stops applying falls through to the walk.
    let cache_key = (
        core.intern_id(&start),
        core.intern_id(&call.selector),
        call.is_class_method,
        bridge_receiver,
    );
    if let Some(resolution) = core.dispatch_cache_get(cache_key) {
        match resolution {
            CachedResolution::GuestImp { imp, types, stub } => {
                if stub {
                    core.log_trap(&call.class, &call.selector);
                }
                return call_guest_imp(core, call, imp, &types);
            }
            CachedResolution::HostClass(class_id) => {
                let class = core.intern_name(class_id).to_string();
                match try_class(cell, core, &class, call) {
                    Ok(result) => return Ok(result),
                    Err(BridgeError::UnknownSelector { .. }) => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
    // Phase 1: guest IMPs win over host routing for guest
    // receivers and class methods, walking the whole chain
    // first so a superclass IMP (UIView setFrame:) is not
    // shadowed by host routing at a subclass step.
    if !bridge_receiver {
        let mut class = start.clone();
        for _ in 0..256 {
            if let Some((imp, types)) = core
                .guest_imp_in_class(&class, &call.selector, call.is_class_method)
                .map(|m| (m.imp, m.types.clone()))
            {
                let stub = cell.borrow().stub_classes.contains(&class);
                core.dispatch_cache_put(
                    cache_key,
                    CachedResolution::GuestImp {
                        imp,
                        types: Rc::from(types.as_str()),
                        stub,
                    },
                );
                if stub {
                    core.log_trap(&call.class, &call.selector);
                }
                return call_guest_imp(core, call, imp, &types);
            }
            match core.superclass_name(&class).map(|s| s.to_string()) {
                Some(superclass) => class = superclass,
                None => break,
            }
        }
    }
    // Phase 2: host routing walk (HLE registries, NSObject
    // basics). Stub classes fall through here for the
    // host-real selectors their traps exclude; mirrored
    // guest views fall through for host-covered selectors
    // the guest dylib does not implement (layout anchors).
    {
        let mut class = start.clone();
        for _ in 0..256 {
            let result = try_class(cell, core, &class, call);
            match result {
                Ok(result) => {
                    let class_id = core.intern_id(&class);
                    core.dispatch_cache_put(cache_key, CachedResolution::HostClass(class_id));
                    return Ok(result);
                }
                Err(BridgeError::UnknownSelector { .. }) => {
                    match core.superclass_name(&class).map(|s| s.to_string()) {
                        Some(superclass) => class = superclass,
                        None => break,
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    // Phase 3: bridge receivers reach guest IMPs only when
    // host routing covers nothing: survey traps record the
    // census, and guest categories still apply.
    if bridge_receiver {
        let mut class = start.clone();
        for _ in 0..256 {
            if let Some((imp, types)) = core
                .guest_imp_in_class(&class, &call.selector, call.is_class_method)
                .map(|m| (m.imp, m.types.clone()))
            {
                let stub = cell.borrow().stub_classes.contains(&class);
                core.dispatch_cache_put(
                    cache_key,
                    CachedResolution::GuestImp {
                        imp,
                        types: Rc::from(types.as_str()),
                        stub,
                    },
                );
                if stub {
                    core.log_trap(&call.class, &call.selector);
                }
                return call_guest_imp(core, call, imp, &types);
            }
            match core.superclass_name(&class).map(|s| s.to_string()) {
                Some(superclass) => class = superclass,
                None => break,
            }
        }
    }
    Err(unknown_selector(&call.class, &call.selector))
}

/// The guest address a dispatch result refers to.
pub(crate) fn result_addr(core: &mut BridgeCore, result: &MsgSendResult) -> u64 {
    match result {
        MsgSendResult::Value(addr) => *addr,
        MsgSendResult::Object { class, handle } => core.object_addr_for(class, *handle),
        _ => 0,
    }
}

/// The host handle a dispatch result carries, when it is a
/// bridge object.
fn object_of_result(result: &MsgSendResult) -> Option<u64> {
    match result {
        MsgSendResult::Object { handle, .. } => Some(*handle),
        MsgSendResult::Value(addr) => Some(*addr),
        _ => None,
    }
}

/// Allocate an instance of the receiver class.
fn alloc_dispatch(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    // Survey stub classes keep host allocation: their trap
    // IMPs still fire for uncovered selectors, but covered
    // behavior (windows, views, strings) needs a host object
    // behind the receiver. Real guest classes allocate in
    // guest memory as before.
    let is_stub = cell.borrow().stub_classes.contains(&call.class);
    if core.is_guest_class(&call.class) && !is_stub {
        return Ok(MsgSendResult::Value(core.alloc_guest_object(&call.class)?));
    }
    let mut state = cell.borrow_mut();
    if state.is_uikit_class(&call.class) {
        return uikit_dispatch(&mut state, core, &call.class, call);
    }
    if state.is_foundation_class(&call.class) {
        let id = foundation_alloc(&mut state, &call.class);
        return Ok(state.object_result(core, id));
    }
    match call.class.as_str() {
        "UIApplication" => Ok(MsgSendResult::Object {
            class: "UIApplication".into(),
            handle: 1,
        }),
        _ => {
            // UIResponder and placeholder classes: a generic
            // identity object.
            let handle = state.next_generic_handle;
            state.next_generic_handle += 1;
            Ok(MsgSendResult::Object {
                class: call.class.clone(),
                handle,
            })
        }
    }
}

/// Run a guest IMP for one message and convert its return
/// registers by the method's type encoding.
fn call_guest_imp(
    core: &mut BridgeCore,
    call: &MsgCall,
    imp: u64,
    types: &str,
) -> Result<MsgSendResult, BridgeError> {
    core.log_guest_imp(&call.class, &call.selector);
    let sel = core.intern_selector(&call.selector);
    // x8 is a struct-return destination only for indirect
    // returns: non-HFA structs over 16 bytes (CMTime and
    // friends). HFA geometry returns in v registers and
    // NSRange in x0/x1; for those the forwarded x8 is
    // caller scratch and must not be read or written.
    let return_enc = parse_method_types(types).0;
    let indirect = return_enc.starts_with('{')
        && !matches!(
            struct_name(&return_enc).as_deref(),
            Some("CGRect" | "CGPoint" | "CGSize" | "UIEdgeInsets" | "CGAffineTransform" | "NSRange" | "_NSRange")
        )
        && type_size(&return_enc) > 16;
    let stret_dest = if indirect { call.stret_dest } else { 0 };
    let ret = core.call_guest_method(imp, call.object_addr, sel, &call.args, stret_dest)?;
    Ok(convert_guest_return(core, types, &ret, stret_dest))
}

/// Convert a guest IMP's return registers to a dispatch
/// result by the method type encoding's return type.
fn convert_guest_return(
    core: &BridgeCore,
    types: &str,
    ret: &GuestReturn,
    stret_dest: u64,
) -> MsgSendResult {
    let return_type = types.trim_start_matches(['r', 'n', 'N', 'o', 'O', 'R', 'V']);
    let double_at = |index: usize| -> f64 {
        if stret_dest != 0 {
            core.read_f64(stret_dest + (index as u64) * 8)
                .unwrap_or(0.0)
        } else {
            f64::from_bits(ret.v[index] as u64)
        }
    };
    match return_type.chars().next() {
        Some('v') => MsgSendResult::Void,
        Some('d') => MsgSendResult::Double(double_at(0)),
        Some('f') => MsgSendResult::Float(f32::from_bits(ret.v[0] as u32)),
        Some('{') => {
            let name: String = return_type[1..]
                .chars()
                .take_while(|c| *c != '=' && *c != '}')
                .collect();
            match name.as_str() {
                "CGRect" | "UIEdgeInsets" => {
                    MsgSendResult::Rect(double_at(0), double_at(1), double_at(2), double_at(3))
                }
                "CGPoint" => MsgSendResult::Point(double_at(0), double_at(1)),
                "CGSize" => MsgSendResult::Size(double_at(0), double_at(1)),
                "CGAffineTransform" => MsgSendResult::AffineTransform(
                    double_at(0),
                    double_at(1),
                    double_at(2),
                    double_at(3),
                    double_at(4),
                    double_at(5),
                ),
                "NSRange" | "_NSRange" => MsgSendResult::Pair(ret.x0, ret.x1),
                _ if stret_dest != 0 => MsgSendResult::StructWritten,
                _ => MsgSendResult::Value(ret.x0),
            }
        }
        _ => MsgSendResult::Value(ret.x0),
    }
}

/// The receiver is a guest object (not a bridge object).
fn is_guest_receiver(core: &BridgeCore, call: &MsgCall) -> bool {
    !call.is_class_method
        && call.object_addr != 0
        && core.lookup_object(call.object_addr).is_none()
        && core.is_guest_class(&call.class)
}

/// The receiver is a guest UIViewController subclass instance.
fn is_guest_controller(core: &BridgeCore, call: &MsgCall) -> bool {
    if !is_guest_receiver(core, call) {
        return false;
    }
    let mut class = Some(call.class.clone());
    for _ in 0..64 {
        let Some(name) = class else { return false };
        if name == "UIViewController" {
            return true;
        }
        class = core.superclass_name(&name).map(|s| s.to_string());
    }
    false
}

/// The guest address of the view controller behind a host
/// controller handle, when the controller is guest-backed.
pub(crate) fn guest_controller_addr(state: &HleState, handle: u64) -> Option<u64> {
    state
        .guest_controllers
        .iter()
        .find(|(_, h)| **h == handle)
        .map(|(addr, _)| *addr)
}

/// The UIKit controller handle hosting a guest view
/// controller, created on first use.
pub(crate) fn guest_controller_handle(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
) -> u64 {
    {
        let state = cell.borrow();
        if let Some(handle) = state.guest_controllers.get(&addr) {
            return *handle;
        }
    }
    // A host controller (tab/nav container from a stub
    // class) is its own handle; creating a fresh host
    // UIViewController for it would orphan its hierarchy.
    if let Some((_, handle)) = core.lookup_object(addr) {
        cell.borrow_mut().guest_controllers.insert(addr, handle);
        return handle;
    }
    let guest_class = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
        _ => "UIViewController".to_string(),
    };
    let mut state = cell.borrow_mut();
    guest_controller_handle_for(&mut state, core, addr, &guest_class)
}

/// Drive a guest view controller's view loading: guest
/// loadView IMP when present, a default full-screen view
/// otherwise, then the guest viewDidLoad IMP. Reentrant view
/// access from inside loadView/viewDidLoad returns at once
/// (the loading set guards it).
pub(crate) fn drive_guest_view_load(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
) -> Result<(), BridgeError> {
    {
        let state = cell.borrow_mut();
        if state.guest_views_loaded.contains(&addr) || state.guest_views_loading.contains(&addr) {
            return Ok(());
        }
    }
    let class = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
        _ => return Ok(()),
    };
    cell.borrow_mut().guest_views_loading.insert(addr);
    let handle = guest_controller_handle(cell, core, addr);
    let empty = MsgSendArgs {
        ints: [0; 6],
        floats: [0; 8],
        stack: [0; 8],
    };
    if let Some(method) = core.guest_imp(&class, "loadView", false) {
        let imp = method.imp;
        // Direct lifecycle IMP calls record their guest
        // route like call_guest_imp does, so dispatch
        // splits credit the guest code that ran.
        core.log_guest_imp(&class, "loadView");
        let sel = core.intern_selector("loadView");
        core.call_guest_method(imp, addr, sel, &empty, 0)?;
    }
    if core.is_guest_class("UIView") && !cell.borrow().stub_classes.contains("UIView") {
        // Guest UIKit dylib: the view lives in guest code.
        // loadView's guest IMP sets it through the bridge;
        // create a default guest view through dispatch when
        // it did not, so the mirror follows from the guest
        // initWithFrame: bridge call.
        let guest_view = match core.guest_imp(&class, "view", false) {
            Some(method) => {
                let imp = method.imp;
                core.log_guest_imp(&class, "view");
                let sel = core.intern_selector("view");
                core.call_guest_method(imp, addr, sel, &empty, 0)
                    .map(|ret| ret.x0)
                    .unwrap_or(0)
            }
            None => 0,
        };
        if guest_view == 0 {
            let alloc_call = MsgCall {
                class: "UIView".to_string(),
                is_class_method: true,
                object: None,
                object_addr: core.guest_class("UIView").map(|g| g.class_addr).unwrap_or(0),
                selector: "alloc".to_string(),
                args: empty.clone(),
                super_class: None,
                stret_dest: 0,
            };
            let allocated = dispatch_call(cell, core, &alloc_call)?;
            let view_addr = result_addr(core, &allocated);
            if view_addr != 0 {
                let bounds = uikit::main_screen_bounds();
                let mut args = empty.clone();
                args.floats[0] = (bounds.origin.x as f64).to_bits() as u128;
                args.floats[1] = (bounds.origin.y as f64).to_bits() as u128;
                args.floats[2] = (bounds.size.width as f64).to_bits() as u128;
                args.floats[3] = (bounds.size.height as f64).to_bits() as u128;
                let init_call = MsgCall {
                    class: "UIView".to_string(),
                    is_class_method: false,
                    object: None,
                    object_addr: view_addr,
                    selector: "initWithFrame:".to_string(),
                    args,
                    super_class: None,
                    stret_dest: 0,
                };
                let _ = dispatch_call(cell, core, &init_call)?;
                let mut set_args = empty.clone();
                set_args.ints[0] = view_addr;
                let set_call = MsgCall {
                    class: class.clone(),
                    is_class_method: false,
                    object: None,
                    object_addr: addr,
                    selector: "setView:".to_string(),
                    args: set_args,
                    super_class: None,
                    stret_dest: 0,
                };
                let _ = dispatch_call(cell, core, &set_call)?;
            }
        }
    } else {
        let mut state = cell.borrow_mut();
        let has_view = matches!(
            state.uikit.dispatch_value("UIViewController", "view", handle, &[]),
            Ok(DispatchValue::Object(view)) if view != 0
        );
        if !has_view {
            if let Ok(DispatchValue::Object(view)) =
                state.uikit.dispatch_class("UIView", "alloc", &[])
            {
                let _ = state.uikit.dispatch_value(
                    "UIView",
                    "initWithFrame:",
                    view,
                    &[DispatchArg::Rect(uikit::main_screen_bounds())],
                );
                let _ = state.uikit.dispatch_value(
                    "UIViewController",
                    "setView:",
                    handle,
                    &[DispatchArg::Object(view)],
                );
            }
        }
    }
    if let Some(method) = core.guest_imp(&class, "viewDidLoad", false) {
        let imp = method.imp;
        core.log_guest_imp(&class, "viewDidLoad");
        let sel = core.intern_selector("viewDidLoad");
        core.call_guest_method(imp, addr, sel, &empty, 0)?;
    }
    let mut state = cell.borrow_mut();
    let _ = state
        .uikit
        .dispatch_value("UIViewController", "viewDidLoad", handle, &[]);
    state.guest_views_loading.remove(&addr);
    state.guest_views_loaded.insert(addr);
    Ok(())
}

/// Container ancestry for a guest controller, resolved
/// through the host hierarchy: the host controller handle
/// answers navigationController/tabBarController/
/// splitViewController/parentViewController, and the
/// result converts back to a guest or bridge address.
/// `None` falls through to the guest IMP (nil ancestry).
fn guest_container_ancestor(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Option<MsgSendResult> {
    let handle = guest_controller_handle(cell, core, call.object_addr);
    if handle == 0 {
        return None;
    }
    let mut state = cell.borrow_mut();
    let result = state
        .uikit
        .dispatch_value("UIViewController", &call.selector, handle, &[])
        .ok()?;
    match result {
        DispatchValue::Object(ancestor) if ancestor != 0 => {
            Some(MsgSendResult::Value(addr_for_handle(
                &mut state, core, ancestor,
            )))
        }
        _ => None,
    }
}

/// `setRootViewController:` with a guest controller: host it,
/// load its view in guest code, and root it. Returns `None`
/// for the ordinary bridge-object path.
fn set_root_view_controller(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<Option<MsgSendResult>, BridgeError> {
    let arg = call.args.ints[0];
    if arg == 0 || core.lookup_object(arg).is_some() {
        return Ok(None);
    }
    let handle = guest_controller_handle(cell, core, arg);
    if handle == 0 {
        cell.borrow_mut().root_controller_addr = arg;
        return Ok(Some(MsgSendResult::Void));
    }
    drive_guest_view_load(cell, core, arg)?;
    let mut state = cell.borrow_mut();
    state.root_controller_addr = arg;
    state
        .uikit
        .dispatch_value(
            "UIWindow",
            "setRootViewController:",
            call.object.unwrap_or(0),
            &[DispatchArg::Object(handle)],
        )
        .map_err(|e| BridgeError::Dispatch(e.to_string()))?;
    Ok(Some(MsgSendResult::Void))
}

/// `makeKeyAndVisible`: load the guest root controller's view
/// when needed, make the window key and visible, then run the
/// guest appearance methods.
fn make_key_and_visible(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let root = cell.borrow().root_controller_addr;
    if root != 0 {
        drive_guest_view_load(cell, core, root)?;
    }
    let result = {
        let mut state = cell.borrow_mut();
        uikit_dispatch(&mut state, core, "UIWindow", call)
    }?;
    // Appearance transitions queued by the host reach the
    // guest lifecycle IMPs through the drain.
    drain_uikit_pending(cell, core);
    Ok(result)
}

/// Receiver-identity result for `init`-style returns.
fn self_result(call: &MsgCall) -> MsgSendResult {
    match call.object {
        Some(handle) if handle != call.object_addr => MsgSendResult::Object {
            class: call.class.clone(),
            handle,
        },
        _ => MsgSendResult::Value(call.object_addr),
    }
}

/// The NSObject basics, run at the NSObject step of the chain
/// walk so guest overrides of these selectors win. `alloc` and
/// `new` never reach here: dispatch handles them before the
/// walk.
fn basics(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    if !BASICS.contains(&selector) {
        return Err(unknown_selector(&call.class, selector));
    }
    // performSelector: reenters dispatch; run it without the
    // state borrow held.
    if matches!(
        selector,
        "performSelector:" | "performSelector:withObject:" | "performSelector:withObject:withObject:"
    ) {
        let name = core
            .selector_name(call.args.ints[0])
            .map_err(|_| BridgeError::BadSelectorString)?;
        let mut ints = [0u64; 6];
        if selector != "performSelector:" {
            ints[0] = call.args.ints[1];
        }
        if selector == "performSelector:withObject:withObject:" {
            ints[1] = call.args.ints[2];
        }
        let inner = MsgCall {
            class: call.class.clone(),
            is_class_method: call.is_class_method,
            object: call.object,
            object_addr: call.object_addr,
            selector: name,
            args: objc_runtime::bridge::MsgSendArgs {
                ints,
                floats: [0; 8],
                stack: [0; 8],
            },
            super_class: None,
            stret_dest: 0,
        };
        return dispatch_call(cell, core, &inner);
    }
    let mut state = cell.borrow_mut();
    let state = &mut *state;
    (|| -> Result<MsgSendResult, BridgeError> {
        match selector {
            "class" => Ok(MsgSendResult::Value(
                core.class_object(&call.class).unwrap_or(call.object_addr),
            )),
            "superclass" => Ok(MsgSendResult::Value(
                core.superclass_name(&call.class)
                    .map(|name| name.to_string())
                    .map(|name| state.ensure_class(core, &name))
                    .unwrap_or(0),
            )),
            "alloc" | "new" => Err(unknown_selector(&call.class, selector)),
            "init" => {
                if call.is_class_method {
                    Err(unknown_selector(&call.class, selector))
                } else {
                    Ok(self_result(call))
                }
            }
            "dealloc" => Ok(MsgSendResult::Void),
            "retain" => Ok(MsgSendResult::Value(core.retain(call.object_addr))),
            "release" => {
                core.release(call.object_addr);
                Ok(MsgSendResult::Void)
            }
            "autorelease" => Ok(MsgSendResult::Value(core.autorelease(call.object_addr))),
            "retainCount" => Ok(MsgSendResult::Value(core.refcount(call.object_addr) as u64)),
            "copy" | "mutableCopy" => copy_object(state, core, call, selector == "mutableCopy"),
            "description" => {
                if call.class == "NSString" || call.class == "NSMutableString" {
                    return Ok(self_result(call));
                }
                if let Some(id) = state.foundation_id_of(core, call.object_addr) {
                    let text = state.foundation.object_description(id);
                    let id = state.foundation.nsstring(&text);
                    return Ok(state.object_result(core, id));
                }
                let text = format!("<{}: 0x{:x}>", call.class, call.object_addr);
                let id = state.foundation.nsstring(&text);
                Ok(state.object_result(core, id))
            }
            "hash" => {
                if let Some(id) = state.foundation_id_of(core, call.object_addr) {
                    return Ok(MsgSendResult::Value(state.foundation.object_hash(id)));
                }
                Ok(MsgSendResult::Value(call.object_addr))
            }
            "isEqual:" => {
                if let Some(id) = state.foundation_id_of(core, call.object_addr) {
                    let other = state.foundation_id_or_external(core, call.args.ints[0]);
                    let equal = other
                        .map(|other| state.foundation.objects_equal(id, other))
                        .unwrap_or(false);
                    return Ok(MsgSendResult::Value(u64::from(equal)));
                }
                Ok(MsgSendResult::Value(u64::from(
                    call.args.ints[0] == call.object_addr,
                )))
            }
            "respondsToSelector:" => {
                let name = core.selector_name(call.args.ints[0]).unwrap_or_default();
                Ok(MsgSendResult::Value(u64::from(responds_to(
                    state, core, call, &name,
                ))))
            }
            "isKindOfClass:" => {
                let target = core
                    .class_name(call.args.ints[0])
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let mut class = Some(call.class.clone());
                let mut found = false;
                while let Some(name) = class {
                    if name == target {
                        found = true;
                        break;
                    }
                    class = core.superclass_name(&name).map(|s| s.to_string());
                }
                Ok(MsgSendResult::Value(u64::from(found)))
            }
            "isMemberOfClass:" => {
                let target = core.class_name(call.args.ints[0]).unwrap_or("");
                Ok(MsgSendResult::Value(u64::from(target == call.class)))
            }
            "conformsToProtocol:" => Ok(MsgSendResult::Value(0)),
            "isProxy" => Ok(MsgSendResult::Value(0)),
            "zone" => Ok(MsgSendResult::Value(0)),
            "performSelector:" | "performSelector:withObject:"
            | "performSelector:withObject:withObject:" => {
                unreachable!("handled before the state borrow")
            }
            _ => Err(unknown_selector(&call.class, selector)),
        }
    })()
}

fn foundation_alloc(state: &mut HleState, class: &str) -> ObjectId {
    state
        .foundation
        .alloc_default(class)
        .unwrap_or_else(|| state.foundation.nsstring(""))
}

fn copy_object(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    mutable: bool,
) -> Result<MsgSendResult, BridgeError> {
    if let Some(id) = state.foundation_id_of(core, call.object_addr) {
        if let Ok(copied) = state.foundation.copy_object(id, mutable) {
            return Ok(state.object_result(core, copied));
        }
    }
    if let Some(value) = state.nsstring_value_of(core, call.object_addr) {
        let id = if mutable {
            state.foundation.nsmutable_string_with(&value)
        } else {
            state.foundation.nsstring(&value)
        };
        return Ok(state.object_result(core, id));
    }
    if call.class == "NSArray" || call.class == "NSMutableArray" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let count = state.foundation.nsarray_count(id).unwrap_or(0);
            let mut items = Vec::new();
            for i in 0..count {
                if let Ok(item) = state.foundation.nsarray_object_at(id, i) {
                    items.push(item);
                }
            }
            let copied = if mutable {
                let array = state.foundation.nsmutable_array();
                for item in items {
                    let _ = state.foundation.send_message(
                        "NSMutableArray",
                        "addObject:",
                        array,
                        &[FoundationValue::Object(item)],
                    );
                }
                array
            } else {
                state.foundation.nsarray(&items)
            };
            return Ok(state.object_result(core, copied));
        }
    }
    Ok(MsgSendResult::Value(core.retain(call.object_addr)))
}

fn responds_to(state: &HleState, core: &BridgeCore, call: &MsgCall, selector: &str) -> bool {
    if BASICS.contains(&selector) {
        return true;
    }
    // For guest receivers of guest classes, IMP presence is
    // the truth: host dispatch answers unknown for guest
    // classes without an IMP, so registry listings (which
    // include protocol methods under unrelated classes) must
    // not claim the selector. Bridge receivers keep host
    // registry semantics.
    let bridge_receiver =
        !call.is_class_method && core.lookup_object(call.object_addr).is_some();
    let mut class = Some(call.class.clone());
    while let Some(name) = class {
        if core
            .guest_imp_in_class(&name, selector, call.is_class_method)
            .is_some()
        {
            return true;
        }
        if core.is_guest_class(&name) && !bridge_receiver {
            class = core.superclass_name(&name).map(|s| s.to_string());
            continue;
        }
        for registry in [&state.uikit.objc, &state.foundation.objc] {
            if let Some(class_id) = registry.class_id(&name) {
                if let Some(registered) = registry.class(class_id) {
                    if registered.methods.iter().any(|m| m.name == selector) {
                        return true;
                    }
                }
            }
        }
        if foundation_extra(&name, selector) {
            return true;
        }
        if name == "UIApplication"
            && matches!(
                selector,
                "sharedApplication"
                    | "delegate"
                    | "setDelegate:"
                    | "keyWindow"
                    | "windows"
                    | "applicationState"
                    | "openURL:"
            )
        {
            return true;
        }
        if name == "UIResponder"
            && (selector.starts_with("touches")
                || matches!(
                    selector,
                    "nextResponder"
                        | "canBecomeFirstResponder"
                        | "becomeFirstResponder"
                        | "resignFirstResponder"
                        | "isFirstResponder"
                ))
        {
            return true;
        }
        class = core.superclass_name(&name).map(|s| s.to_string());
    }
    false
}

fn try_class(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    // Real guest classes: guest IMPs run in the chain walk
    // before this step; no IMP here means the walk continues
    // to the superclass. Survey stub classes are partial:
    // selectors the stub excludes are host-real, so the walk
    // falls through to host routing at this step instead.
    // Bridge receivers (host objects of guest-implemented
    // classes, e.g. a host UILabel under guest UIKit) also
    // fall through: their behavior lives host-side.
    let (is_stub, guest_mirrored) = {
        let state = cell.borrow();
        let mirrored = !call.is_class_method
            && state.is_uikit_class(class)
            && (state.guest_views.contains_key(&call.object_addr)
                || state.guest_controllers.contains_key(&call.object_addr)
                || is_guest_controller(core, call)
                || (is_guest_receiver(core, call)
                    && guest_class_inherits(core, &call.class, "UIView")));
        (state.stub_classes.contains(class), mirrored)
    };
    let bridge_receiver =
        !call.is_class_method && core.lookup_object(call.object_addr).is_some();
    if core.is_guest_class(class) && !is_stub && !bridge_receiver && !guest_mirrored {
        return Err(unknown_selector(&call.class, &call.selector));
    }
    // NSObject basics run before registry routing: the UIKit
    // registry also lists NSObject, and routing it there
    // would shadow `class`, `init`, and the rest. Foundation
    // NSObject methods (KVC, KVO, delayed performs) route to
    // Foundation dispatch.
    if class == "NSObject" {
        if BASICS.contains(&call.selector.as_str()) {
            return basics(cell, core, call);
        }
        return foundation_dispatch(cell, core, class, call);
    }
    // Foundation-internal receivers (undo proxies, auth
    // challenge senders) route by object identity.
    if !call.is_class_method
        && cell
            .borrow_mut()
            .foundation_id_of(core, call.object_addr)
            .is_some()
        && !cell.borrow().is_foundation_class(class)
        && !cell.borrow().is_uikit_class(class)
    {
        return foundation_dispatch(cell, core, class, call);
    }
    if cell.borrow().is_uikit_class(class) {
        let result = {
            let mut state = cell.borrow_mut();
            uikit_dispatch(&mut state, core, class, call)
        };
        if result.is_ok() {
            drain_uikit_pending(cell, core);
        }
        return result;
    }
    if matches!(
        class,
        "NSString" | "NSMutableString" | "NSAttributedString" | "NSMutableAttributedString"
    ) {
        let mut state = cell.borrow_mut();
        if let Some(result) = string_drawing_interception(&mut state, core, class, call) {
            return result;
        }
    }
    if cell.borrow().is_foundation_class(class) {
        return foundation_dispatch(cell, core, class, call);
    }
    match class {
        "UIApplication" => {
            let mut state = cell.borrow_mut();
            application_dispatch(&mut state, core, call)
        }
        "UIResponder" => responder_dispatch(call),
        _ => Err(unknown_selector(&call.class, &call.selector)),
    }
}

/// Init-family selectors return the receiver.
fn is_init_selector(selector: &str) -> bool {
    selector == "init" || selector.starts_with("initWith")
}

/// The UIKit handle for a message receiver: the hosting
/// controller handle for a guest view controller (created on
/// first use), else the bridge object handle.
fn resolve_uikit_handle(state: &mut HleState, core: &mut BridgeCore, call: &MsgCall) -> u64 {
    if let Some(handle) = state.guest_controllers.get(&call.object_addr) {
        return *handle;
    }
    if let Some(handle) = state.guest_views.get(&call.object_addr) {
        return *handle;
    }
    if is_guest_controller(core, call) {
        return guest_controller_handle_for(state, core, call.object_addr, &call.class);
    }
    if is_guest_receiver(core, call) && guest_class_inherits(core, &call.class, "UIView") {
        return guest_view_handle(state, core, call.object_addr);
    }
    call.object
        .or_else(|| core.lookup_object(call.object_addr).map(|(_, handle)| handle))
        .unwrap_or(0)
}

fn uikit_handle_of(core: &BridgeCore, addr: u64) -> u64 {
    if addr == 0 {
        return 0;
    }
    core.lookup_object(addr).map(|(_, h)| h).unwrap_or(addr)
}

fn rect_arg(call: &MsgCall) -> CGRect {
    CGRect::new(
        call.args.double(0) as f32,
        call.args.double(1) as f32,
        call.args.double(2) as f32,
        call.args.double(3) as f32,
    )
}

// --- UIKit guest hosting ---

/// The nearest UIKit-registered ancestor of a guest class
/// under `root`, so guest subclasses get the specialized host
/// state of the UIKit class they extend (a guest navigation
/// controller hosts as UINavigationController, and so on).
fn nearest_uikit_class(
    state: &HleState,
    core: &BridgeCore,
    guest_class: &str,
    root: &str,
) -> String {
    let mut current = Some(guest_class.to_string());
    for _ in 0..64 {
        let Some(name) = current else { break };
        if state.is_uikit_class(&name) && state.uikit.class_inherits(&name, root) {
            return name;
        }
        current = core.superclass_name(&name).map(|s| s.to_string());
    }
    root.to_string()
}

/// Whether a guest class descends from a UIKit root class.
fn guest_class_inherits(core: &BridgeCore, guest_class: &str, root: &str) -> bool {
    let mut current = Some(guest_class.to_string());
    for _ in 0..64 {
        let Some(name) = current else { return false };
        if name == root {
            return true;
        }
        current = core.superclass_name(&name).map(|s| s.to_string());
    }
    false
}

/// The UIKit view handle hosting a guest view, created on
/// first use with the nearest registered UIView subclass.
pub(crate) fn guest_view_handle(state: &mut HleState, core: &mut BridgeCore, addr: u64) -> u64 {
    if let Some(handle) = state.guest_views.get(&addr) {
        return *handle;
    }
    let guest_class = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
        _ => return 0,
    };
    let class = nearest_uikit_class(state, core, &guest_class, "UIView");
    let handle = match state.uikit.dispatch_class(&class, "alloc", &[]) {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => return 0,
    };
    state.guest_views.insert(addr, handle);
    handle
}

/// The guest address hosting a UIKit handle, when the handle
/// belongs to a guest controller or guest view.
fn guest_addr_for_handle(state: &HleState, handle: u64) -> Option<u64> {
    state
        .guest_controllers
        .iter()
        .find(|(_, h)| **h == handle)
        .map(|(addr, _)| *addr)
        .or_else(|| {
            state
                .guest_views
                .iter()
                .find(|(_, h)| **h == handle)
                .map(|(addr, _)| *addr)
        })
}

/// The guest address a host handle refers to: the guest
/// object itself for guest-hosted handles, else a bridge
/// object address of the handle's class.
fn addr_for_handle(state: &HleState, core: &mut BridgeCore, handle: u64) -> u64 {
    if handle == 0 {
        return 0;
    }
    if let Some(addr) = guest_addr_for_handle(state, handle) {
        return addr;
    }
    if state.uikit_foundation_ids.contains(&handle) {
        return foundation_addr_of(state, core, ObjectId(handle));
    }
    let class = state
        .uikit
        .handle_class(handle)
        .unwrap_or_else(|| "NSObject".to_string());
    core.object_addr_for(&class, handle)
}

/// The guest address of a Foundation object, computed
/// without a mutable state borrow (the addr_of twin).
fn foundation_addr_of(state: &HleState, core: &mut BridgeCore, id: ObjectId) -> u64 {
    if let Some(&addr) = state.unarchived_guest.get(&id) {
        return addr;
    }
    if let Some(addr) = state.foundation.external_addr(id) {
        if addr != 0 {
            return addr;
        }
        let class = state
            .foundation
            .object_class_name(id)
            .unwrap_or_else(|_| "NSObject".to_string());
        return core.class_object(&class).unwrap_or(0);
    }
    let class = state
        .foundation
        .object_class_name(id)
        .unwrap_or_else(|_| "NSObject".to_string());
    core.object_addr_for(&class, id.0)
}

/// The guest address an ObjRef refers to.
fn objref_addr(state: &HleState, core: &mut BridgeCore, reference: uikit::wave2::ObjRef) -> u64 {
    if reference.id == 0 {
        return 0;
    }
    if reference.guest {
        return reference.id;
    }
    addr_for_handle(state, core, reference.id)
}

/// The guest address behind a raw target or delegate value:
/// guest addresses sit above 4 GiB in the guest address
/// space, host handles below it.
fn raw_ref_addr(state: &HleState, core: &mut BridgeCore, value: u64) -> u64 {
    if value == 0 {
        return 0;
    }
    if core.lookup_object(value).is_some() {
        return value;
    }
    if value >= 0x1_0000_0000 {
        return value;
    }
    addr_for_handle(state, core, value)
}

/// The declared type encoding for a UIKit method, walking
/// the superclass chain.
fn uikit_method_types(state: &HleState, class: &str, selector: &str) -> Option<String> {
    let key = (class.to_string(), selector.to_string());
    if let Some(cached) = state.method_types_cache.borrow().get(&key) {
        return cached.clone();
    }
    let result = uikit_method_types_uncached(state, class, selector);
    state.method_types_cache.borrow_mut().insert(key, result.clone());
    result
}

fn uikit_method_types_uncached(state: &HleState, class: &str, selector: &str) -> Option<String> {
    let mut current = Some(class.to_string());
    for _ in 0..32 {
        let name = current?;
        if let Some(class_id) = state.uikit.objc.class_id(&name) {
            if let Some(registered) = state.uikit.objc.class(class_id) {
                if let Some(method) = registered.methods.iter().find(|m| m.name == selector) {
                    return Some(method.types.clone());
                }
            }
        }
        current = state.superclass_of(&name);
    }
    None
}

/// Convert one guest object address to a UIKit dispatch
/// argument: Foundation objects become their UIKit values
/// (strings to text, arrays to object lists, dates to
/// timestamps), guest controllers and views become their
/// host handles, and other guest objects stay guest refs.
/// String contents of a guest NSString/NSMutableString
/// object served by a guest dylib (GuestFoundation), read
/// through its UTF8String IMP. The IMP is a leaf in the
/// guest string implementation, so calling it while the
/// state borrow is held does not reenter dispatch.
fn guest_string_value(core: &mut BridgeCore, addr: u64) -> Option<String> {
    let class = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
        _ => return None,
    };
    if class != "NSString" && class != "NSMutableString" {
        return None;
    }
    let imp = core.guest_imp(&class, "UTF8String", false)?.imp;
    let sel = core.intern_selector("UTF8String");
    let args = MsgSendArgs {
        ints: [0; 6],
        floats: [0; 8],
        stack: [0; 8],
    };
    let ret = core.call_guest_method(imp, addr, sel, &args, 0).ok()?;
    if ret.x0 == 0 {
        return Some(String::new());
    }
    core.read_cstr(ret.x0).ok()
}

/// Element addresses of a guest NSArray/NSMutableArray
/// served by a guest dylib, read through its count and
/// objectAtIndex: IMPs (leaf storage reads).
fn guest_array_elements(core: &mut BridgeCore, addr: u64) -> Option<Vec<u64>> {
    let class = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
        _ => return None,
    };
    if class != "NSArray" && class != "NSMutableArray" {
        return None;
    }
    let count_imp = core.guest_imp(&class, "count", false)?.imp;
    let count_sel = core.intern_selector("count");
    let empty = MsgSendArgs {
        ints: [0; 6],
        floats: [0; 8],
        stack: [0; 8],
    };
    let count = core
        .call_guest_method(count_imp, addr, count_sel, &empty, 0)
        .ok()?
        .x0;
    if count > 4096 {
        return None;
    }
    let at_imp = core.guest_imp(&class, "objectAtIndex:", false)?.imp;
    let at_sel = core.intern_selector("objectAtIndex:");
    let mut elements = Vec::new();
    for index in 0..count {
        let mut args = empty.clone();
        args.ints[0] = index;
        let ret = core.call_guest_method(at_imp, addr, at_sel, &args, 0).ok()?;
        elements.push(ret.x0);
    }
    Some(elements)
}

fn dispatch_object_arg(state: &mut HleState, core: &mut BridgeCore, addr: u64) -> DispatchArg {
    if addr == 0 {
        return DispatchArg::Object(0);
    }
    if let Some(value) = core.cf_string_value(addr) {
        return DispatchArg::Text(value);
    }
    if let Some((class, handle)) = core.lookup_object(addr) {
        if state.is_foundation_class(&class) {
            return foundation_object_arg(state, core, ObjectId(handle), &class);
        }
        return DispatchArg::Object(handle);
    }
    match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => {
            DispatchArg::Text(name)
        }
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
            if class == "NSString" || class == "NSMutableString" {
                if let Some(value) = guest_string_value(core, addr) {
                    return DispatchArg::Text(value);
                }
            }
            if class == "NSArray" || class == "NSMutableArray" {
            if let Some(elements) = guest_array_elements(core, addr) {
                    let converted: Vec<DispatchArg> = elements
                        .iter()
                        .map(|element| dispatch_object_arg(state, core, *element))
                        .collect();
                    if converted
                        .iter()
                        .all(|arg| matches!(arg, DispatchArg::Text(_)))
                    {
                        return DispatchArg::Texts(
                            converted
                                .into_iter()
                                .map(|arg| match arg {
                                    DispatchArg::Text(text) => text,
                                    _ => String::new(),
                                })
                                .collect(),
                        );
                    }
                    return DispatchArg::Objects(
                        converted
                            .into_iter()
                            .map(|arg| match arg {
                                DispatchArg::Object(handle) => handle,
                                DispatchArg::Guest(addr) => addr,
                                _ => 0,
                            })
                            .collect(),
                    );
                }
            }
            if guest_class_inherits(core, &class, "UIViewController") {
                DispatchArg::Object(guest_controller_handle_for(state, core, addr, &class))
            } else if guest_class_inherits(core, &class, "UIView") {
                DispatchArg::Object(guest_view_handle(state, core, addr))
            } else {
                DispatchArg::Guest(addr)
            }
        }
        _ => DispatchArg::Guest(addr),
    }
}

/// The host handle a Foundation array element contributes to
/// a UIKit object list.
fn foundation_element_handle(state: &mut HleState, core: &mut BridgeCore, id: ObjectId) -> u64 {
    if let Some(addr) = state.foundation.external_addr(id) {
        if addr != 0 {
            return match dispatch_object_arg(state, core, addr) {
                DispatchArg::Object(handle) => handle,
                DispatchArg::Guest(addr) => addr,
                _ => {
                    state.uikit_foundation_ids.insert(id.0);
                    id.0
                }
            };
        }
    }
    let class = state
        .foundation
        .object_class_name(id)
        .unwrap_or_else(|_| "NSObject".to_string());
    match foundation_object_arg(state, core, id, &class) {
        DispatchArg::Object(handle) => handle,
        DispatchArg::Guest(addr) => addr,
        _ => {
            state.uikit_foundation_ids.insert(id.0);
            id.0
        }
    }
}

/// Convert a Foundation object to its UIKit dispatch value.
fn foundation_object_arg(
    state: &mut HleState,
    core: &mut BridgeCore,
    id: ObjectId,
    class: &str,
) -> DispatchArg {
    match class {
        "NSString" | "NSMutableString" => {
            DispatchArg::Text(state.foundation.nsstring_value(id).unwrap_or_default())
        }
        "NSArray" | "NSMutableArray" => {
            let count = state.foundation.nsarray_count(id).unwrap_or(0);
            let mut elements = Vec::new();
            for index in 0..count {
                if let Ok(element) = state.foundation.nsarray_object_at(id, index) {
                    elements.push(element);
                }
            }
            let all_strings = elements.iter().all(|element| {
                matches!(
                    state.foundation.object_class_name(*element).as_deref(),
                    Ok("NSString" | "NSMutableString")
                )
            });
            if all_strings {
                DispatchArg::Texts(
                    elements
                        .iter()
                        .map(|element| {
                            state.foundation.nsstring_value(*element).unwrap_or_default()
                        })
                        .collect(),
                )
            } else {
                DispatchArg::Objects(
                    elements
                        .iter()
                        .map(|element| foundation_element_handle(state, core, *element))
                        .collect(),
                )
            }
        }
        "NSData" | "NSMutableData" => {
            DispatchArg::Data(state.foundation.nsdata_bytes(id).unwrap_or_default())
        }
        "NSDate" => DispatchArg::Date(state.foundation.nsdate_interval(id).unwrap_or(0.0)),
        "NSIndexPath" => {
            let section = foundation_int_send(state, "NSIndexPath", "indexAtPosition:", id, 0);
            let row = foundation_int_send(state, "NSIndexPath", "indexAtPosition:", id, 1);
            DispatchArg::IndexPath(section, row)
        }
        "NSDictionary" | "NSMutableDictionary" => {
            DispatchArg::Attrs(foundation_dict_to_attrs(state, core, id))
        }
        "NSAttributedString" | "NSMutableAttributedString" => {
            DispatchArg::Attributed(foundation_attributed_runs(state, core, id))
        }
        "NSNumber" => match state.foundation.nsnumber_value(id) {
            Some(foundation::NumberValue::Double(value)) => DispatchArg::Number(value),
            Some(foundation::NumberValue::Bool(value)) => DispatchArg::Bool(value),
            Some(foundation::NumberValue::Int(value)) => DispatchArg::Int(value),
            Some(foundation::NumberValue::UInt(value)) => DispatchArg::Int(value as i64),
            _ => DispatchArg::Number(
                state.foundation.nsnumber_double_value(id).unwrap_or(0.0),
            ),
        },
        "NSURL" => DispatchArg::Text(
            state
                .foundation
                .nsurl_absolute_string(id)
                .unwrap_or_default(),
        ),
        "NSValue" => nsvalue_dispatch_arg(state, id),
        "NSParagraphStyle" | "NSMutableParagraphStyle" => {
            DispatchArg::Object(uikit_paragraph_style_for(state, id))
        }
        "NSNull" => DispatchArg::Object(0),
        _ => {
            state.uikit_foundation_ids.insert(id.0);
            DispatchArg::Object(id.0)
        }
    }
}

/// One integer-returning Foundation send.
fn foundation_int_send(
    state: &mut HleState,
    class: &str,
    selector: &str,
    id: ObjectId,
    arg: i64,
) -> i64 {
    match state
        .foundation
        .send_message(class, selector, id, &[FoundationValue::Int(arg)])
    {
        Ok(FoundationValue::Int(value)) => value,
        _ => 0,
    }
}

/// NSValue payloads become the matching UIKit struct value.
fn nsvalue_dispatch_arg(state: &mut HleState, id: ObjectId) -> DispatchArg {
    let types = match state.foundation.send_message("NSValue", "objCType", id, &[]) {
        Ok(FoundationValue::String(types)) => types,
        _ => return DispatchArg::Object(0),
    };
    let value = |state: &mut HleState, selector: &str| {
        state.foundation.send_message("NSValue", selector, id, &[])
    };
    match types.as_str() {
        "{CGPoint=dd}" => match value(state, "pointValue") {
            Ok(FoundationValue::Point(x, y)) => {
                DispatchArg::Point(coregraphics::CGPoint::new(x as f32, y as f32))
            }
            _ => DispatchArg::Object(0),
        },
        "{CGSize=dd}" => match value(state, "sizeValue") {
            Ok(FoundationValue::Size(w, h)) => {
                DispatchArg::Size(coregraphics::CGSize::new(w as f32, h as f32))
            }
            _ => DispatchArg::Object(0),
        },
        "{CGRect={CGPoint=dd}{CGSize=dd}}" => match value(state, "rectValue") {
            Ok(FoundationValue::Rect(x, y, w, h)) => {
                DispatchArg::Rect(CGRect::new(x as f32, y as f32, w as f32, h as f32))
            }
            _ => DispatchArg::Object(0),
        },
        "{NSRange=QQ}" => match value(state, "rangeValue") {
            Ok(FoundationValue::Range { location, length }) => {
                DispatchArg::Range(location, length)
            }
            _ => DispatchArg::Object(0),
        },
        "{CGAffineTransform=dddddd}" => match value(state, "CGAffineTransformValue") {
            Ok(FoundationValue::Transform(t)) => DispatchArg::Transform(t),
            _ => DispatchArg::Object(0),
        },
        "{UIEdgeInsets=dddd}" => match value(state, "UIEdgeInsetsValue") {
            Ok(FoundationValue::Insets(t, l, b, r)) => {
                DispatchArg::Insets(t as f32, l as f32, b as f32, r as f32)
            }
            _ => DispatchArg::Object(0),
        },
        "d" | "f" => match value(state, "doubleValue") {
            Ok(FoundationValue::Double(v)) => DispatchArg::Number(v),
            _ => DispatchArg::Object(0),
        },
        "c" | "B" => match value(state, "boolValue") {
            Ok(FoundationValue::Bool(v)) => DispatchArg::Bool(v),
            _ => DispatchArg::Object(0),
        },
        "@" => match value(state, "nonretainedObjectValue") {
            Ok(FoundationValue::Object(object)) => {
                state.uikit_foundation_ids.insert(object.0);
                DispatchArg::Object(object.0)
            }
            _ => DispatchArg::Object(0),
        },
        _ => match value(state, "longLongValue") {
            Ok(FoundationValue::Int(v)) => DispatchArg::Int(v),
            _ => DispatchArg::Object(0),
        },
    }
}

/// The UIKit paragraph-style aux handle mirroring a
/// Foundation paragraph style, created and synced on demand.
fn uikit_paragraph_style_for(state: &mut HleState, id: ObjectId) -> u64 {
    if let Some(handle) = state.foundation_paragraph_styles.get(&id) {
        return *handle;
    }
    let handle = match state.uikit.dispatch_class("NSParagraphStyle", "alloc", &[]) {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => return 0,
    };
    let field = |state: &mut HleState, selector: &str| -> f64 {
        match state
            .foundation
            .send_message("NSParagraphStyle", selector, id, &[])
        {
            Ok(FoundationValue::Double(v)) => v,
            Ok(FoundationValue::Int(v)) => v as f64,
            _ => 0.0,
        }
    };
    let alignment = field(state, "alignment") as i64;
    let line_spacing = field(state, "lineSpacing") as f32;
    let paragraph_spacing = field(state, "paragraphSpacing") as f32;
    let first_line = field(state, "firstLineHeadIndent") as f32;
    let head = field(state, "headIndent") as f32;
    let tail = field(state, "tailIndent") as f32;
    let line_break = field(state, "lineBreakMode") as i64;
    let min_height = field(state, "minimumLineHeight") as f32;
    let max_height = field(state, "maximumLineHeight") as f32;
    state.uikit.wave2.textkit.paragraph_styles.insert(
        handle,
        uikit::wave2::text::ParagraphStyleState {
            alignment,
            line_spacing,
            paragraph_spacing,
            first_line_head_indent: first_line,
            head_indent: head,
            tail_indent: tail,
            line_break_mode: line_break,
            minimum_line_height: min_height,
            maximum_line_height: max_height,
        },
    );
    state.foundation_paragraph_styles.insert(id, handle);
    handle
}

/// A Foundation attribute dictionary as UIKit attribute
/// pairs: fonts and colors become their real values.
fn foundation_dict_to_attrs(
    state: &mut HleState,
    core: &mut BridgeCore,
    id: ObjectId,
) -> Vec<(String, uikit::AttrValue)> {
    let entries = state.foundation.nsdictionary_entries(id).unwrap_or_default();
    let mut attrs = Vec::new();
    for (key, value) in entries {
        let name = state.foundation.nsstring_value(key).unwrap_or_default();
        attrs.push((name, foundation_attr_value(state, core, value)));
    }
    attrs
}

fn foundation_attr_value(
    state: &mut HleState,
    core: &mut BridgeCore,
    id: ObjectId,
) -> uikit::AttrValue {
    if let Some(addr) = state.foundation.external_addr(id) {
        if addr != 0 {
            if let Some((class, handle)) = core.lookup_object(addr) {
                match class.as_str() {
                    "UIFont" => {
                        if let Some(font) = state.uikit.fonts.get(&handle) {
                            return uikit::AttrValue::Font(font.clone());
                        }
                    }
                    "UIColor" => {
                        if let Some(color) = state.uikit.resolved_color(handle) {
                            return uikit::AttrValue::Color(color);
                        }
                    }
                    _ => {}
                }
                return uikit::AttrValue::Object(handle);
            }
            return uikit::AttrValue::Guest(addr);
        }
    }
    let class = state
        .foundation
        .object_class_name(id)
        .unwrap_or_else(|_| "NSObject".to_string());
    match class.as_str() {
        "NSString" | "NSMutableString" => {
            uikit::AttrValue::Text(state.foundation.nsstring_value(id).unwrap_or_default())
        }
        "NSNumber" => {
            uikit::AttrValue::Number(state.foundation.nsnumber_double_value(id).unwrap_or(0.0))
        }
        "NSParagraphStyle" | "NSMutableParagraphStyle" => {
            uikit::AttrValue::Object(uikit_paragraph_style_for(state, id))
        }
        "NSURL" => uikit::AttrValue::Text(
            state.foundation.nsurl_absolute_string(id).unwrap_or_default(),
        ),
        _ => {
            state.uikit_foundation_ids.insert(id.0);
            uikit::AttrValue::Object(id.0)
        }
    }
}

/// A Foundation attributed string as UIKit runs: consecutive
/// UTF-16 units sharing one attribute dictionary form a run.
fn foundation_attributed_runs(
    state: &mut HleState,
    core: &mut BridgeCore,
    id: ObjectId,
) -> Vec<uikit::AttrRun> {
    let class = state
        .foundation
        .object_class_name(id)
        .unwrap_or_else(|_| "NSAttributedString".to_string());
    let text = match state.foundation.send_message(&class, "string", id, &[]) {
        Ok(FoundationValue::Object(string_id)) => {
            state.foundation.nsstring_value(string_id).unwrap_or_default()
        }
        _ => String::new(),
    };
    if text.is_empty() {
        return Vec::new();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut runs = Vec::new();
    let mut start = 0usize;
    let mut current_dict: Option<ObjectId> = None;
    let dict_at = |state: &mut HleState, index: usize| -> Option<ObjectId> {
        match state.foundation.send_message(
            &class,
            "attributesAtIndex:effectiveRange:",
            id,
            &[
                FoundationValue::Int(index as i64),
                FoundationValue::GuestAddr(0),
            ],
        ) {
            Ok(FoundationValue::Object(dict)) => Some(dict),
            _ => None,
        }
    };
    for index in 0..units.len() {
        let dict = dict_at(state, index);
        if index == 0 {
            current_dict = dict;
        } else if dict != current_dict {
            runs.push(attr_run_from_dict(state, core, &units[start..index], current_dict));
            start = index;
            current_dict = dict;
        }
    }
    runs.push(attr_run_from_dict(state, core, &units[start..], current_dict));
    runs
}

fn attr_run_from_dict(
    state: &mut HleState,
    core: &mut BridgeCore,
    units: &[u16],
    dict: Option<ObjectId>,
) -> uikit::AttrRun {
    let mut run = uikit::AttrRun {
        text: String::from_utf16_lossy(units),
        font: None,
        color: None,
    };
    if let Some(dict) = dict {
        for (name, value) in foundation_dict_to_attrs(state, core, dict) {
            match (name.as_str(), value) {
                ("NSFont", uikit::AttrValue::Font(font)) => run.font = Some(font),
                ("NSColor" | "NSForegroundColor", uikit::AttrValue::Color(color)) => {
                    run.color = Some(color)
                }
                _ => {}
            }
        }
    }
    run
}

/// Convert typed UIKit arguments from the declared encoding.
fn convert_uikit_args_typed(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    types: &str,
) -> Vec<DispatchArg> {
    let (_return_type, arg_types) = parse_method_types(types);
    let mut cursor = ArgCursor::new();
    let mut args = Vec::new();
    for enc in &arg_types {
        args.push(convert_uikit_arg(state, core, call, enc, &mut cursor));
    }
    args
}

fn convert_uikit_arg(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    enc: &str,
    cursor: &mut ArgCursor,
) -> DispatchArg {
    match enc.chars().next() {
        Some('@') => {
            let addr = cursor.next_int(call);
            if enc == "@?" {
                DispatchArg::Object(addr)
            } else {
                dispatch_object_arg(state, core, addr)
            }
        }
        Some('#') => {
            let addr = cursor.next_int(call);
            if addr == 0 {
                DispatchArg::Object(0)
            } else {
                DispatchArg::Text(core.class_name(addr).unwrap_or("NSObject").to_string())
            }
        }
        Some(':') => {
            let addr = cursor.next_int(call);
            DispatchArg::Text(core.selector_name(addr).unwrap_or_default())
        }
        Some('c' | 'C' | 'B') => DispatchArg::Bool(cursor.next_int(call) != 0),
        Some('s') => DispatchArg::Int(cursor.next_int(call) as i16 as i64),
        Some('S') => DispatchArg::Int(cursor.next_int(call) as u16 as i64),
        Some('i') => DispatchArg::Int(cursor.next_int(call) as i32 as i64),
        Some('I') => DispatchArg::Int(cursor.next_int(call) as u32 as i64),
        Some('f') => DispatchArg::Number(cursor.next_float(call) as f64),
        Some('d') => DispatchArg::Number(cursor.next_double(call)),
        Some('*') => {
            let addr = cursor.next_int(call);
            if addr == 0 {
                DispatchArg::Object(0)
            } else {
                DispatchArg::Text(core.read_cstr(addr).unwrap_or_default())
            }
        }
        Some('^') => DispatchArg::Object(cursor.next_int(call)),
        Some('{') => {
            let name = struct_name(enc).unwrap_or_default();
            // Known structs read straight from the argument
            // registers: declared encodings may omit the
            // member list ({CGRect} with no '=').
            match name.as_str() {
                "CGRect" => {
                    return DispatchArg::Rect(CGRect::new(
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                    ));
                }
                "CGPoint" | "CGVector" | "UIOffset" => {
                    return DispatchArg::Point(coregraphics::CGPoint::new(
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                    ));
                }
                "CGSize" => {
                    return DispatchArg::Size(coregraphics::CGSize::new(
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                    ));
                }
                "UIEdgeInsets" | "NSDirectionalEdgeInsets" => {
                    return DispatchArg::Insets(
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                        cursor.next_double(call) as f32,
                    );
                }
                "NSRange" | "_NSRange" => {
                    return DispatchArg::Range(cursor.next_int(call), cursor.next_int(call));
                }
                "CGAffineTransform" => {
                    let ptr = cursor.next_int(call);
                    let bytes = core.read_bytes(ptr, 48).unwrap_or_else(|_| vec![0u8; 48]);
                    let mut values = [0.0f64; 6];
                    for (index, value) in values.iter_mut().enumerate() {
                        *value = f64::from_le_bytes(
                            bytes[index * 8..index * 8 + 8].try_into().unwrap(),
                        );
                    }
                    return DispatchArg::Transform(values);
                }
                "CATransform3D" => {
                    let ptr = cursor.next_int(call);
                    let bytes = core.read_bytes(ptr, 128).unwrap_or_else(|_| vec![0u8; 128]);
                    let double_at = |index: usize| -> f64 {
                        f64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap())
                    };
                    return DispatchArg::Transform([
                        double_at(0),
                        double_at(1),
                        double_at(4),
                        double_at(5),
                        double_at(12),
                        double_at(13),
                    ]);
                }
                _ => {}
            }
            let bytes = read_struct_bytes(core, call, enc, cursor);
            let double_at = |index: usize| -> f64 {
                let start = index * 8;
                if start + 8 <= bytes.len() {
                    f64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
                } else {
                    0.0
                }
            };
            let int_at = |index: usize| -> u64 {
                let start = index * 8;
                if start + 8 <= bytes.len() {
                    u64::from_le_bytes(bytes[start..start + 8].try_into().unwrap())
                } else {
                    0
                }
            };
            match name.as_str() {
                "CGRect" => DispatchArg::Rect(CGRect::new(
                    double_at(0) as f32,
                    double_at(1) as f32,
                    double_at(2) as f32,
                    double_at(3) as f32,
                )),
                "CGPoint" | "CGVector" | "UIOffset" => DispatchArg::Point(
                    coregraphics::CGPoint::new(double_at(0) as f32, double_at(1) as f32),
                ),
                "CGSize" => DispatchArg::Size(coregraphics::CGSize::new(
                    double_at(0) as f32,
                    double_at(1) as f32,
                )),
                "UIEdgeInsets" | "NSDirectionalEdgeInsets" => DispatchArg::Insets(
                    double_at(0) as f32,
                    double_at(1) as f32,
                    double_at(2) as f32,
                    double_at(3) as f32,
                ),
                "CGAffineTransform" => DispatchArg::Transform([
                    double_at(0),
                    double_at(1),
                    double_at(2),
                    double_at(3),
                    double_at(4),
                    double_at(5),
                ]),
                "CATransform3D" => DispatchArg::Transform([
                    double_at(0),
                    double_at(1),
                    double_at(4),
                    double_at(5),
                    double_at(12),
                    double_at(13),
                ]),
                "NSRange" | "_NSRange" => DispatchArg::Range(int_at(0), int_at(1)),
                _ => {
                    if bytes.len() >= 32 {
                        DispatchArg::Rect(CGRect::new(
                            double_at(0) as f32,
                            double_at(1) as f32,
                            double_at(2) as f32,
                            double_at(3) as f32,
                        ))
                    } else if bytes.len() >= 16 {
                        DispatchArg::Point(coregraphics::CGPoint::new(
                            double_at(0) as f32,
                            double_at(1) as f32,
                        ))
                    } else {
                        DispatchArg::Int(int_at(0) as i64)
                    }
                }
            }
        }
        Some('[') => {
            let _ = read_struct_bytes(core, call, enc, cursor);
            DispatchArg::Object(0)
        }
        Some('v') => DispatchArg::Int(0),
        _ => DispatchArg::Int(cursor.next_int(call) as i64),
    }
}

fn convert_uikit_args_legacy(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Vec<DispatchArg> {
    let ints = &call.args.ints;
    let text = |state: &mut HleState, core: &mut BridgeCore, addr: u64| {
        DispatchArg::Text(state.nsstring_value_of(core, addr).unwrap_or_default())
    };
    match call.selector.as_str() {
        "initWithFrame:" | "setFrame:" => vec![DispatchArg::Rect(rect_arg(call))],
        "setTitle:forState:" => vec![
            text(state, core, ints[0]),
            DispatchArg::Int(ints[1] as i64),
        ],
        "addTarget:action:forControlEvents:" => vec![
            DispatchArg::Object(ints[0]),
            DispatchArg::Text(core.selector_name(ints[1]).unwrap_or_default()),
            DispatchArg::Int(ints[2] as i64),
        ],
        "setText:" | "setPlaceholder:" | "setTitle:" => vec![text(state, core, ints[0])],
        "setBackgroundColor:" | "addSubview:" | "setFont:" | "setTextColor:"
        | "setRootViewController:" | "setView:" | "addArrangedSubview:" => {
            vec![DispatchArg::Object(uikit_handle_of(core, ints[0]))]
        }
        "presentViewController:animated:completion:" => vec![
            DispatchArg::Object(uikit_handle_of(core, ints[0])),
            DispatchArg::Bool(ints[1] != 0),
            DispatchArg::Object(ints[2]),
        ],
        "pushViewController:animated:" => vec![
            DispatchArg::Object(uikit_handle_of(core, ints[0])),
            DispatchArg::Bool(ints[1] != 0),
        ],
        "systemFontOfSize:" | "setAlpha:" => {
            vec![DispatchArg::Number(call.args.double(0))]
        }
        "setProgress:animated:" | "setValue:animated:" | "setOn:animated:"
        | "setDate:animated:" => vec![
            DispatchArg::Number(call.args.double(0)),
            DispatchArg::Bool(ints[0] != 0),
        ],
        "setHidden:" | "setEditable:" | "setPrefersLargeTitles:" | "setTranslucent:" => {
            vec![DispatchArg::Bool(ints[0] != 0)]
        }
        "buttonWithType:" | "setTag:" | "setTextAlignment:" | "setNumberOfPages:"
        | "setCurrentPage:" | "setSelectedSegmentIndex:" | "setSelectedIndex:"
        | "titleForSegmentAtIndex:" | "numberOfRowsInSection:" | "numberOfItemsInSection:"
        | "datePickerMode" => vec![DispatchArg::Int(ints[0] as i64)],
        _ => {
            let count = call.selector.matches(':').count();
            let mut args = Vec::new();
            for i in 0..count.min(6) {
                let addr = ints[i];
                if let Some((_, handle)) = core.lookup_object(addr) {
                    args.push(DispatchArg::Object(handle));
                } else if let Some(value) = state.nsstring_value_of(core, addr) {
                    args.push(DispatchArg::Text(value));
                } else {
                    args.push(DispatchArg::Int(addr as i64));
                }
            }
            args
        }
    }
}

/// The Foundation paragraph style mirroring a UIKit
/// paragraph-style handle, created and synced on demand.
fn foundation_paragraph_style_for(state: &mut HleState, handle: u64) -> ObjectId {
    if let Some(id) = state
        .foundation_paragraph_styles
        .iter()
        .find(|(_, h)| **h == handle)
        .map(|(id, _)| *id)
    {
        return id;
    }
    let id = foundation_alloc(state, "NSParagraphStyle");
    if let Some(style) = state
        .uikit
        .wave2
        .textkit
        .paragraph_styles
        .get(&handle)
        .cloned()
    {
        let set_int = |state: &mut HleState, selector: &str, value: i64| {
            let _ = state.foundation.send_message(
                "NSMutableParagraphStyle",
                selector,
                id,
                &[FoundationValue::Int(value)],
            );
        };
        let set_double = |state: &mut HleState, selector: &str, value: f32| {
            let _ = state.foundation.send_message(
                "NSMutableParagraphStyle",
                selector,
                id,
                &[FoundationValue::Double(value as f64)],
            );
        };
        set_int(state, "setAlignment:", style.alignment);
        set_double(state, "setLineSpacing:", style.line_spacing);
        set_double(state, "setParagraphSpacing:", style.paragraph_spacing);
        set_double(state, "setFirstLineHeadIndent:", style.first_line_head_indent);
        set_double(state, "setHeadIndent:", style.head_indent);
        set_double(state, "setTailIndent:", style.tail_indent);
        set_int(state, "setLineBreakMode:", style.line_break_mode);
        set_double(state, "setMinimumLineHeight:", style.minimum_line_height);
        set_double(state, "setMaximumLineHeight:", style.maximum_line_height);
    }
    state.foundation_paragraph_styles.insert(id, handle);
    id
}

/// A Foundation NSIndexPath for a section and row.
fn foundation_indexpath(state: &mut HleState, section: i64, row: i64) -> ObjectId {
    match state.foundation.send_class_message(
        "NSIndexPath",
        "indexPathForRow:inSection:",
        &[FoundationValue::Int(row), FoundationValue::Int(section)],
    ) {
        Ok(FoundationValue::Object(id)) => id,
        _ => foundation_alloc(state, "NSIndexPath"),
    }
}

/// UIKit attribute pairs as a Foundation dictionary: fonts
/// and colors become external stand-ins for their bridge
/// objects so a later read recovers the same values.
fn foundation_dict_from_attrs(
    state: &mut HleState,
    core: &mut BridgeCore,
    attrs: &[(String, uikit::AttrValue)],
) -> ObjectId {
    let mut pairs = Vec::new();
    for (name, value) in attrs {
        let key = state.foundation.nsstring(name);
        let value_id = match value {
            uikit::AttrValue::Font(font) => {
                let handle = state.uikit.register_font(font.clone());
                let addr = core.object_addr_for("UIFont", handle);
                state.foundation.external_object(addr, "UIFont")
            }
            uikit::AttrValue::Color(color) => {
                let handle = state.uikit.register_color(*color);
                let addr = core.object_addr_for("UIColor", handle);
                state.foundation.external_object(addr, "UIColor")
            }
            uikit::AttrValue::Text(text) => state.foundation.nsstring(text),
            uikit::AttrValue::Number(number) => state.foundation.nsnumber_double(*number),
            uikit::AttrValue::Object(handle) => {
                let addr = addr_for_handle(state, core, *handle);
                match state.foundation_id_or_external(core, addr) {
                    Some(id) => id,
                    None => foundation_alloc(state, "NSNull"),
                }
            }
            uikit::AttrValue::Guest(addr) => state.foundation.external_object(*addr, "NSObject"),
        };
        pairs.push((key, value_id));
    }
    state
        .foundation
        .nsdictionary(&pairs)
        .unwrap_or_else(|_| foundation_alloc(state, "NSDictionary"))
}

/// UIKit runs as a Foundation attributed string.
fn foundation_attributed_from_runs(
    state: &mut HleState,
    core: &mut BridgeCore,
    runs: &[uikit::AttrRun],
) -> ObjectId {
    let text: String = runs.iter().map(|run| run.text.clone()).collect();
    let id = foundation_alloc(state, "NSMutableAttributedString");
    let string_id = state.foundation.nsstring(&text);
    let _ = state.foundation.send_message(
        "NSMutableAttributedString",
        "initWithString:",
        id,
        &[FoundationValue::Object(string_id)],
    );
    let mut location = 0u64;
    for run in runs {
        let length = run.text.encode_utf16().count() as u64;
        if length == 0 {
            continue;
        }
        let mut attrs: Vec<(String, uikit::AttrValue)> = Vec::new();
        if let Some(font) = &run.font {
            attrs.push(("NSFont".to_string(), uikit::AttrValue::Font(font.clone())));
        }
        if let Some(color) = &run.color {
            attrs.push(("NSColor".to_string(), uikit::AttrValue::Color(*color)));
        }
        if !attrs.is_empty() {
            let dict = foundation_dict_from_attrs(state, core, &attrs);
            let _ = state.foundation.send_message(
                "NSMutableAttributedString",
                "addAttributes:range:",
                id,
                &[
                    FoundationValue::Object(dict),
                    FoundationValue::Range { location, length },
                ],
            );
        }
        location += length;
    }
    id
}

/// A dispatch result for one UIKit object handle: guest
/// identity for guest-hosted handles, Foundation objects for
/// Foundation-class handles, else a bridge object of the
/// handle's registered class.
fn uikit_object_result(
    state: &mut HleState,
    core: &mut BridgeCore,
    handle: u64,
    return_class: Option<&str>,
    selector: &str,
    receiver_class: &str,
) -> MsgSendResult {
    if handle == 0 {
        return MsgSendResult::Value(0);
    }
    if let Some(addr) = guest_addr_for_handle(state, handle) {
        return MsgSendResult::Value(addr);
    }
    if handle == uikit::wave2::misc::APP_HANDLE && state.app_object_addr != 0 {
        return MsgSendResult::Value(state.app_object_addr);
    }
    if state.uikit_foundation_ids.contains(&handle) {
        return state.object_result(core, ObjectId(handle));
    }
    let class = state.uikit.handle_class(handle);
    if let Some(class) = &class {
        if class == "NSIndexPath" {
            let (section, row) = state
                .uikit
                .wave2
                .index_paths
                .get(&handle)
                .copied()
                .unwrap_or((0, 0));
            let id = foundation_indexpath(state, section as i64, row as i64);
            return state.object_result(core, id);
        }
        if class == "NSParagraphStyle" || class == "NSMutableParagraphStyle" {
            let id = foundation_paragraph_style_for(state, handle);
            return state.object_result(core, id);
        }
    }
    let class = match selector {
        "layer" | "presentationLayer" | "modelLayer" | "superlayer" | "mask" => {
            "CALayer".to_string()
        }
        _ => class
            .or_else(|| return_class.map(|c| c.to_string()))
            .unwrap_or_else(|| receiver_class.to_string()),
    };
    MsgSendResult::Object { class, handle }
}

/// Convert a UIKit dispatch value to a message result.
fn uikit_value_result(
    state: &mut HleState,
    core: &mut BridgeCore,
    value: DispatchValue,
    types: Option<&str>,
    call: &MsgCall,
) -> MsgSendResult {
    let return_class = types.and_then(|types| {
        let (return_type, _) = parse_method_types(types);
        return_type
            .strip_prefix("@\"")
            .and_then(|rest| rest.strip_suffix('"'))
            .map(|name| name.to_string())
    });
    match value {
        DispatchValue::Void => MsgSendResult::Void,
        DispatchValue::Int(v) => MsgSendResult::Value(v),
        DispatchValue::Double(d) => {
            let is_float = types
                .map(|t| parse_method_types(t).0 == "f")
                .unwrap_or(false);
            if is_float {
                MsgSendResult::Float(d as f32)
            } else {
                MsgSendResult::Double(d)
            }
        }
        DispatchValue::Object(handle) => uikit_object_result(
            state,
            core,
            handle,
            return_class.as_deref(),
            &call.selector,
            &call.class,
        ),
        DispatchValue::Rect(r) => MsgSendResult::Rect(
            r.origin.x as f64,
            r.origin.y as f64,
            r.size.width as f64,
            r.size.height as f64,
        ),
        DispatchValue::Point(p) => MsgSendResult::Point(p.x as f64, p.y as f64),
        DispatchValue::Size(s) => MsgSendResult::Size(s.width as f64, s.height as f64),
        DispatchValue::Insets(t, l, b, r) => {
            MsgSendResult::Rect(t as f64, l as f64, b as f64, r as f64)
        }
        DispatchValue::Range(location, length) => MsgSendResult::Pair(location, length),
        DispatchValue::Transform(t) => {
            MsgSendResult::AffineTransform(t[0], t[1], t[2], t[3], t[4], t[5])
        }
        DispatchValue::Data(bytes) => {
            let id = state.foundation.nsdata(&bytes);
            state.object_result(core, id)
        }
        DispatchValue::Objects(handles) => {
            let mut ids = Vec::new();
            for handle in handles {
                if handle == 0 {
                    ids.push(foundation_alloc(state, "NSNull"));
                    continue;
                }
                let result = uikit_object_result(
                    state,
                    core,
                    handle,
                    None,
                    &call.selector,
                    &call.class,
                );
                let addr = result_addr(core, &result);
                match state.foundation_id_or_external(core, addr) {
                    Some(id) => ids.push(id),
                    None => ids.push(foundation_alloc(state, "NSNull")),
                }
            }
            let id = state.foundation.nsarray(&ids);
            state.object_result(core, id)
        }
        DispatchValue::Texts(texts) => {
            let ids: Vec<ObjectId> = texts
                .iter()
                .map(|text| state.foundation.nsstring(text))
                .collect();
            let id = state.foundation.nsarray(&ids);
            state.object_result(core, id)
        }
        DispatchValue::IndexPath(section, row) => {
            let id = foundation_indexpath(state, section, row);
            state.object_result(core, id)
        }
        DispatchValue::Guest(addr) => MsgSendResult::Value(addr),
        DispatchValue::Attributed(runs) => {
            let id = foundation_attributed_from_runs(state, core, &runs);
            state.object_result(core, id)
        }
        DispatchValue::Attrs(attrs) => {
            let id = foundation_dict_from_attrs(state, core, &attrs);
            state.object_result(core, id)
        }
        DispatchValue::Date(timestamp) => {
            let id = state.foundation.nsdate(timestamp);
            state.object_result(core, id)
        }
        DispatchValue::Text(t) => {
            let id = state.foundation.nsstring(&t);
            state.object_result(core, id)
        }
    }
}

/// Renderer drawing actions run the guest block between the
/// host begin and finish, so the returned image or PDF
/// carries the guest's drawing.
fn renderer_interception(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let handle = resolve_uikit_handle(state, core, call);
    let selector = call.selector.as_str();
    let is_pdf = matches!(
        selector,
        "pdfDataWithActions:" | "writePDFToURL:withActions:" | "writePDFToFile:withActions:"
    ) || state.uikit.class_inherits(&call.class, "UIGraphicsPDFRenderer")
        && selector == "runDrawingActions:";
    let block = match selector {
        "jpegDataWithCompressionQuality:actions:" => call.args.ints[0],
        "writePDFToURL:withActions:" | "writePDFToFile:withActions:" => call.args.ints[1],
        _ => call.args.ints[0],
    };
    let context = if is_pdf {
        uikit::wave2::misc::pdf_renderer_begin(&mut state.uikit, handle)
    } else {
        uikit::wave2::misc::image_renderer_begin(&mut state.uikit, handle)
    };
    if block != 0 {
        let context_class = if is_pdf {
            "UIGraphicsPDFRendererContext"
        } else {
            "UIGraphicsImageRendererContext"
        };
        let context_addr = core.object_addr_for(context_class, context);
        let copied = core.copy_block(block)?;
        core.call_guest_block(copied, &[context_addr], &[])?;
    }
    match selector {
        "imageWithActions:" => {
            let image = uikit::wave2::misc::image_renderer_finish(&mut state.uikit);
            Ok(uikit_object_result(state, core, image, Some("UIImage"), selector, &call.class))
        }
        "pngDataWithActions:" => {
            let image = uikit::wave2::misc::image_renderer_finish(&mut state.uikit);
            let bytes = state
                .uikit
                .wave2
                .images
                .get(&image)
                .map(|state_image| state_image.image.to_png_bytes())
                .unwrap_or_default();
            let id = state.foundation.nsdata(&bytes);
            Ok(state.object_result(core, id))
        }
        "jpegDataWithCompressionQuality:actions:" => {
            let image = uikit::wave2::misc::image_renderer_finish(&mut state.uikit);
            let quality = call.args.double(0).clamp(0.0, 1.0) as f32;
            let bytes = state
                .uikit
                .wave2
                .images
                .get(&image)
                .map(|state_image| state_image.image.to_jpeg_bytes(quality))
                .unwrap_or_default();
            let id = state.foundation.nsdata(&bytes);
            Ok(state.object_result(core, id))
        }
        "pdfDataWithActions:" => {
            let bytes = uikit::wave2::misc::pdf_renderer_finish(&mut state.uikit);
            let id = state.foundation.nsdata(&bytes);
            Ok(state.object_result(core, id))
        }
        "writePDFToURL:withActions:" | "writePDFToFile:withActions:" => {
            let bytes = uikit::wave2::misc::pdf_renderer_finish(&mut state.uikit);
            let target = if selector == "writePDFToURL:withActions:" {
                state
                    .nsstring_value_of(core, call.args.ints[0])
                    .map(|url| url.strip_prefix("file://").unwrap_or(&url).to_string())
                    .unwrap_or_default()
            } else {
                state.nsstring_value_of(core, call.args.ints[0]).unwrap_or_default()
            };
            let data_id = state.foundation.nsdata(&bytes);
            let path_id = state.foundation.nsstring(&target);
            let written = state.foundation.send_message(
                "NSData",
                "writeToFile:atomically:",
                data_id,
                &[
                    FoundationValue::Object(path_id),
                    FoundationValue::Bool(true),
                ],
            );
            Ok(MsgSendResult::Value(match written {
                Ok(FoundationValue::Bool(true)) => 1,
                _ => 0,
            }))
        }
        _ => {
            if is_pdf {
                let _ = uikit::wave2::misc::pdf_renderer_finish(&mut state.uikit);
            } else {
                let _ = uikit::wave2::misc::image_renderer_finish(&mut state.uikit);
            }
            Ok(MsgSendResult::Void)
        }
    }
}

/// UIColor component getters write through guest pointers.
fn color_components_interception(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let handle = resolve_uikit_handle(state, core, call);
    let pattern = state
        .uikit
        .wave2
        .color_ext
        .get(&handle)
        .map(|ext| ext.pattern_image != 0)
        .unwrap_or(false);
    let color = state.uikit.resolved_color(handle);
    let write = |core: &mut BridgeCore, ptr: u64, value: f64| {
        if ptr != 0 {
            let _ = core.write_bytes(ptr, &value.to_le_bytes());
        }
    };
    let Some(color) = color.filter(|_| !pattern) else {
        return Ok(MsgSendResult::Value(0));
    };
    let (r, g, b, a) = (color.r as f64, color.g as f64, color.b as f64, color.a as f64);
    match call.selector.as_str() {
        "getRed:green:blue:alpha:" => {
            write(core, call.args.ints[0], r);
            write(core, call.args.ints[1], g);
            write(core, call.args.ints[2], b);
            write(core, call.args.ints[3], a);
        }
        "getWhite:alpha:" => {
            write(core, call.args.ints[0], 0.299 * r + 0.587 * g + 0.114 * b);
            write(core, call.args.ints[1], a);
        }
        _ => {
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let delta = max - min;
            let hue = if delta == 0.0 {
                0.0
            } else if max == r {
                ((g - b) / delta).rem_euclid(6.0) / 6.0
            } else if max == g {
                ((b - r) / delta + 2.0) / 6.0
            } else {
                ((r - g) / delta + 4.0) / 6.0
            };
            let saturation = if max == 0.0 { 0.0 } else { delta / max };
            write(core, call.args.ints[0], hue);
            write(core, call.args.ints[1], saturation);
            write(core, call.args.ints[2], max);
            write(core, call.args.ints[3], a);
        }
    }
    Ok(MsgSendResult::Value(1))
}

/// Dequeue returns the guest cell object when the guest
/// registered a cell class for the identifier, so guest
/// ivars and IMPs live on the returned object.
fn dequeue_interception(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let handle = resolve_uikit_handle(state, core, call);
    let args = convert_uikit_args(state, core, call, class);
    let result = state
        .uikit
        .dispatch_value(class, &call.selector, handle, &args)
        .map_err(|e| BridgeError::Dispatch(format!("uikit {class} {}: {e}", call.selector)))?;
    let DispatchValue::Object(cell_view) = result else {
        return Ok(MsgSendResult::Value(0));
    };
    if cell_view == 0 {
        return Ok(MsgSendResult::Value(0));
    }
    if let Some(addr) = guest_addr_for_handle(state, cell_view) {
        return Ok(MsgSendResult::Value(addr));
    }
    let identifier = match call.selector.as_str() {
        "dequeueReusableSupplementaryViewOfKind:withReuseIdentifier:forIndexPath:" => {
            state.nsstring_value_of(core, call.args.ints[1]).unwrap_or_default()
        }
        _ => state.nsstring_value_of(core, call.args.ints[0]).unwrap_or_default(),
    };
    let registered = state
        .cell_registrations
        .get(&(handle, identifier.clone()))
        .cloned()
        .or_else(|| {
            state
                .uikit
                .wave2
                .table_ext
                .get(&uikit::ViewId(handle as u32))
                .and_then(|t| t.cell_classes.get(&identifier).cloned())
        })
        .or_else(|| {
            state
                .uikit
                .wave2
                .collection_ext
                .get(&uikit::ViewId(handle as u32))
                .and_then(|c| c.cell_classes.get(&identifier).cloned())
        });
    if let Some(guest_class) = registered.filter(|name| core.is_guest_class(name)) {
        let addr = core.alloc_guest_object(&guest_class)?;
        state.guest_views.insert(addr, cell_view);
        if let Some(ext) = state
            .uikit
            .wave2
            .cell_ext
            .get_mut(&uikit::ViewId(cell_view as u32))
        {
            ext.guest_addr = addr;
        }
        return Ok(MsgSendResult::Value(addr));
    }
    Ok(uikit_object_result(state, core, cell_view, None, &call.selector, &call.class))
}

/// The UIKit controller handle hosting a guest view
/// controller of the given guest class, created on first use
/// with the nearest registered UIViewController subclass.
fn guest_controller_handle_for(
    state: &mut HleState,
    core: &BridgeCore,
    addr: u64,
    guest_class: &str,
) -> u64 {
    if let Some(handle) = state.guest_controllers.get(&addr) {
        return *handle;
    }
    let class = nearest_uikit_class(state, core, guest_class, "UIViewController");
    let handle = match state.uikit.dispatch_class(&class, "alloc", &[]) {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => return 0,
    };
    let _ = state.uikit.dispatch_value(&class, "init", handle, &[]);
    state.guest_controllers.insert(addr, handle);
    handle
}

fn convert_uikit_args(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    class: &str,
) -> Vec<DispatchArg> {
    match uikit_method_types(state, class, &call.selector) {
        Some(types) => convert_uikit_args_typed(state, core, call, &types),
        None => convert_uikit_args_legacy(state, core, call),
    }
}

fn uikit_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    // Interceptions that need guest memory or guest code.
    if !call.is_class_method {
        match call.selector.as_str() {
            "imageWithActions:" | "pngDataWithActions:"
            | "jpegDataWithCompressionQuality:actions:" | "pdfDataWithActions:"
            | "writePDFToURL:withActions:" | "writePDFToFile:withActions:"
            | "runDrawingActions:"
                if state.uikit.class_inherits(class, "UIGraphicsRenderer") =>
            {
                return renderer_interception(state, core, call);
            }
            "cgContext"
                if class == "UIGraphicsImageRendererContext"
                    || class == "UIGraphicsPDFRendererContext" =>
            {
                return Ok(MsgSendResult::Value(cg_current_token(state)));
            }
            "getRed:green:blue:alpha:" | "getWhite:alpha:"
            | "getHue:saturation:brightness:alpha:"
                if state.uikit.class_inherits(class, "UIColor") =>
            {
                return color_components_interception(state, core, call);
            }
            "dequeueReusableCellWithIdentifier:"
            | "dequeueReusableCellWithIdentifier:forIndexPath:"
            | "dequeueReusableCellWithReuseIdentifier:forIndexPath:"
            | "dequeueReusableSupplementaryViewOfKind:withReuseIdentifier:forIndexPath:" => {
                return dequeue_interception(state, core, class, call);
            }
            _ => {}
        }
    }
    let args = convert_uikit_args(state, core, call, class);
    // Cell-class registrations name guest classes; record
    // them for dequeue identity.
    if matches!(
        call.selector.as_str(),
        "registerClass:forCellReuseIdentifier:"
            | "registerClass:forSupplementaryViewOfKind:withReuseIdentifier:"
    ) {
        let handle = resolve_uikit_handle(state, core, call);
        let class_name = match args.first() {
            Some(DispatchArg::Text(name)) => name.clone(),
            _ => String::new(),
        };
        let identifier = match args.get(1) {
            Some(DispatchArg::Text(name)) => name.clone(),
            _ => match args.get(2) {
                Some(DispatchArg::Text(name)) => name.clone(),
                _ => String::new(),
            },
        };
        if !class_name.is_empty() && !identifier.is_empty() {
            state
                .cell_registrations
                .insert((handle, identifier), class_name);
        }
    }
    let types = uikit_method_types(state, class, &call.selector);
    // Guest UIKit hierarchy notifications sent to host
    // mirror views: detach maps to the host removal, the
    // will/did-move notifications are no-ops host-side.
    let result = if !call.is_class_method && call.selector == "gu_detachFromSuperview" {
        let handle = resolve_uikit_handle(state, core, call);
        state
            .uikit
            .dispatch_value(class, "removeFromSuperview", handle, &args)
    } else if !call.is_class_method
        && matches!(
            call.selector.as_str(),
            "willMoveToSuperview:" | "didMoveToSuperview"
        )
    {
        Ok(DispatchValue::Void)
    } else if call.is_class_method {
        state.uikit.dispatch_class(class, &call.selector, &args)
    } else {
        let handle = resolve_uikit_handle(state, core, call);
        state
            .uikit
            .dispatch_value(class, &call.selector, handle, &args)
    };
    match result {
        Ok(value) => {
            if call.selector == "makeKeyAndVisible" {
                state.app_window_addr = call.object_addr;
            }
            if class == "UIApplication" && call.selector == "setDelegate:" {
                state.app_delegate_addr = call.args.ints[0];
            }
            // An init-family message on a guest object returns
            // the guest object itself, never a bridge object:
            // `[super init]` in a guest init must keep the
            // guest identity or ivar writes corrupt memory.
            if is_init_selector(&call.selector) && is_guest_receiver(core, call) {
                return Ok(MsgSendResult::Value(call.object_addr));
            }
            // The root view controller keeps its guest
            // identity when the root is a guest controller.
            if call.selector == "rootViewController" && state.root_controller_addr != 0 {
                return Ok(MsgSendResult::Value(state.root_controller_addr));
            }
            Ok(uikit_value_result(state, core, value, types.as_deref(), call))
        }
        Err(UIKitError::UnknownClass(name)) => Err(BridgeError::UnknownClass(name)),
        // Unknown-selector errors must stay UnknownSelector
        // so the superclass chain walk continues.
        Err(UIKitError::UnsupportedDispatch { .. })
        | Err(UIKitError::UnknownSelector(_))
        | Err(UIKitError::NoMethod { .. }) => {
            Err(unknown_selector(&call.class, &call.selector))
        }
        Err(e) => Err(BridgeError::Dispatch(format!(
            "uikit {class} {}: {e}",
            call.selector
        ))),
    }
}

/// The CGContext token for the current graphics context
/// (image stack top, else the PDF page context).
fn cg_current_token(state: &mut HleState) -> u64 {
    if !state.uikit.wave2.graphics_stack.is_empty() {
        let index = state.uikit.wave2.graphics_stack.len() - 1;
        return cg_token_for(state, CgContextSlot::Stack(index));
    }
    if state
        .uikit
        .wave2
        .pdf_stack
        .last()
        .map(|pdf| pdf.current.is_some())
        .unwrap_or(false)
    {
        return cg_token_for(state, CgContextSlot::PdfCurrent);
    }
    0
}

fn cg_token_for(state: &mut HleState, slot: CgContextSlot) -> u64 {
    if let Some((token, _)) = state
        .cg_contexts
        .iter()
        .find(|(_, existing)| **existing == slot)
    {
        return *token;
    }
    let token = state.next_cg_token;
    state.next_cg_token += 1;
    state.cg_contexts.insert(token, slot);
    token
}

/// The context behind a CGContext token.
fn cg_context_mut(state: &mut HleState, token: u64) -> Option<&mut coregraphics::CGContext> {
    match state.cg_contexts.get(&token) {
        Some(CgContextSlot::Stack(index)) => {
            let index = *index;
            state.uikit.wave2.graphics_stack.get_mut(index)
        }
        Some(CgContextSlot::PdfCurrent) => state
            .uikit
            .wave2
            .pdf_stack
            .last_mut()
            .and_then(|pdf| pdf.current.as_mut()),
        Some(CgContextSlot::Owned(_)) => match state.cg_contexts.get_mut(&token) {
            Some(CgContextSlot::Owned(context)) => Some(context),
            _ => None,
        },
        None => None,
    }
}

// --- Objective-C type encoding machinery ---

/// Split a method type encoding into (return type, argument
/// types), skipping qualifiers and frame offsets.
fn parse_method_types(types: &str) -> (String, Vec<String>) {
    let chars: Vec<char> = types.chars().collect();
    let mut pos = 0usize;
    let return_type = parse_one_type(&chars, &mut pos);
    // self and _cmd.
    let _ = parse_one_type(&chars, &mut pos);
    let _ = parse_one_type(&chars, &mut pos);
    let mut args = Vec::new();
    while pos < chars.len() {
        let arg = parse_one_type(&chars, &mut pos);
        if arg.is_empty() {
            break;
        }
        args.push(arg);
    }
    (return_type, args)
}

fn parse_one_type(chars: &[char], pos: &mut usize) -> String {
    while *pos < chars.len() && "rnNoORV ".contains(chars[*pos]) {
        *pos += 1;
    }
    if *pos >= chars.len() {
        return String::new();
    }
    let start = *pos;
    match chars[*pos] {
        '{' | '(' => {
            let open = chars[*pos];
            let close = if open == '{' { '}' } else { ')' };
            let mut depth = 0i32;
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
        '[' => {
            let mut depth = 0i32;
            while *pos < chars.len() {
                if chars[*pos] == '[' {
                    depth += 1;
                } else if chars[*pos] == ']' {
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
            let _ = parse_one_type(chars, pos);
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
                if *pos < chars.len() {
                    *pos += 1;
                }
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
    let text: String = chars[start..*pos].iter().collect();
    // Skip frame offsets.
    while *pos < chars.len() && chars[*pos].is_ascii_digit() {
        *pos += 1;
    }
    text
}

fn struct_name(enc: &str) -> Option<String> {
    if !enc.starts_with('{') {
        return None;
    }
    let name: String = enc[1..]
        .chars()
        .take_while(|c| *c != '=' && *c != '}')
        .collect();
    Some(name)
}

fn struct_members(enc: &str) -> Vec<String> {
    let inner = match enc.find('=') {
        Some(eq) => &enc[eq + 1..enc.len().saturating_sub(1)],
        None => return Vec::new(),
    };
    let chars: Vec<char> = inner.chars().collect();
    let mut pos = 0usize;
    let mut members = Vec::new();
    while pos < chars.len() {
        // Member names in some encodings are quoted; skip them.
        if chars[pos] == '"' {
            pos += 1;
            while pos < chars.len() && chars[pos] != '"' {
                pos += 1;
            }
            pos += 1;
            continue;
        }
        let member = parse_one_type(&chars, &mut pos);
        if member.is_empty() {
            break;
        }
        members.push(member);
    }
    members
}

fn type_align(enc: &str) -> usize {
    match enc.chars().next() {
        Some('c' | 'C' | 'B') => 1,
        Some('s' | 'S') => 2,
        Some('i' | 'I' | 'f' | 'b') => 4,
        Some('{' | '(') => struct_members(enc)
            .iter()
            .map(|m| type_align(m))
            .max()
            .unwrap_or(1)
            .min(16),
        Some('[') => {
            let inner = array_element(enc);
            type_align(&inner)
        }
        _ => 8,
    }
}

fn array_element(enc: &str) -> String {
    let chars: Vec<char> = enc.chars().collect();
    let mut pos = 1usize;
    while pos < chars.len() && chars[pos].is_ascii_digit() {
        pos += 1;
    }
    parse_one_type(&chars, &mut pos)
}

fn array_count(enc: &str) -> usize {
    let digits: String = enc[1..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn type_size(enc: &str) -> usize {
    match enc.chars().next() {
        Some('c' | 'C' | 'B') => 1,
        Some('s' | 'S') => 2,
        Some('i' | 'I' | 'f' | 'b') => 4,
        Some('v') => 0,
        Some('{') => {
            let mut offset = 0usize;
            let mut max_align = 1usize;
            for member in struct_members(enc) {
                let align = type_align(&member);
                max_align = max_align.max(align);
                offset = offset.div_ceil(align) * align;
                offset += type_size(&member);
            }
            offset.div_ceil(max_align) * max_align
        }
        Some('(') => {
            let mut size = 0usize;
            let mut max_align = 1usize;
            for member in struct_members(enc) {
                max_align = max_align.max(type_align(&member));
                size = size.max(type_size(&member));
            }
            size.div_ceil(max_align) * max_align
        }
        Some('[') => array_count(enc) * type_size(&array_element(enc)),
        _ => 8,
    }
}

/// Homogeneous floating-point aggregate: (is_double, count)
/// when the type is a struct of 1-4 same-kind floats/doubles,
/// which AAPCS64 passes in v registers.
fn hfa_info(enc: &str) -> Option<(bool, usize)> {
    fn flatten(enc: &str, out: &mut Vec<char>) -> bool {
        match enc.chars().next() {
            Some('f') => {
                out.push('f');
                true
            }
            Some('d') => {
                out.push('d');
                true
            }
            Some('{') => struct_members(enc).iter().all(|m| flatten(m, out)),
            Some('[') => {
                let element = array_element(enc);
                (0..array_count(enc)).all(|_| flatten(&element, out))
            }
            _ => false,
        }
    }
    if !enc.starts_with('{') {
        return None;
    }
    let mut flat = Vec::new();
    if !flatten(enc, &mut flat) || flat.is_empty() || flat.len() > 4 {
        return None;
    }
    if flat.iter().all(|c| *c == flat[0]) {
        Some((flat[0] == 'd', flat.len()))
    } else {
        None
    }
}

/// Walks AAPCS64 argument registers: x2-x7 then stack for
/// integers, v0-v7 then stack for floats.
struct ArgCursor {
    int_idx: usize,
    float_idx: usize,
    stack_idx: usize,
}

impl ArgCursor {
    fn new() -> Self {
        Self {
            int_idx: 0,
            float_idx: 0,
            stack_idx: 0,
        }
    }

    fn next_int(&mut self, call: &MsgCall) -> u64 {
        if self.int_idx < 6 {
            let value = call.args.ints[self.int_idx];
            self.int_idx += 1;
            value
        } else {
            let value = call.args.stack(self.stack_idx);
            self.stack_idx += 1;
            value
        }
    }

    fn next_double(&mut self, call: &MsgCall) -> f64 {
        if self.float_idx < 8 {
            let value = call.args.double(self.float_idx);
            self.float_idx += 1;
            value
        } else {
            let value = f64::from_bits(call.args.stack(self.stack_idx));
            self.stack_idx += 1;
            value
        }
    }

    fn next_float(&mut self, call: &MsgCall) -> f32 {
        if self.float_idx < 8 {
            let value = call.args.float(self.float_idx);
            self.float_idx += 1;
            value
        } else {
            let value = f32::from_bits(call.args.stack(self.stack_idx) as u32);
            self.stack_idx += 1;
            value
        }
    }
}

fn read_struct_bytes(
    core: &mut BridgeCore,
    call: &MsgCall,
    enc: &str,
    cursor: &mut ArgCursor,
) -> Vec<u8> {
    let size = type_size(enc);
    if let Some((is_double, count)) = hfa_info(enc) {
        let mut bytes = Vec::new();
        for _ in 0..count {
            if is_double {
                bytes.extend_from_slice(&cursor.next_double(call).to_le_bytes());
            } else {
                bytes.extend_from_slice(&cursor.next_float(call).to_le_bytes());
            }
        }
        bytes.truncate(size);
        return bytes;
    }
    if size <= 16 {
        let mut bytes = Vec::new();
        for _ in 0..size.div_ceil(8) {
            bytes.extend_from_slice(&cursor.next_int(call).to_le_bytes());
        }
        bytes.truncate(size);
        return bytes;
    }
    let ptr = cursor.next_int(call);
    core.read_bytes(ptr, size).unwrap_or_else(|_| vec![0u8; size])
}

fn basics_types(selector: &str) -> Option<&'static str> {
    Some(match selector {
        "class" | "superclass" => "#@:",
        "alloc" | "new" | "init" | "retain" | "autorelease" | "copy" | "mutableCopy" => "@@:",
        "dealloc" | "release" => "v@:",
        "retainCount" | "hash" => "Q@:",
        "description" => "@@:",
        "isEqual:" => "c@:@",
        "respondsToSelector:" => "c@::",
        "isKindOfClass:" | "isMemberOfClass:" => "c@:#",
        "conformsToProtocol:" => "c@:@",
        "performSelector:" => "@@::",
        "performSelector:withObject:" => "@@::@",
        "performSelector:withObject:withObject:" => "@@::@@",
        "isProxy" => "c@:",
        "zone" => "^{_NSZone=}@:",
        _ => return None,
    })
}

/// The declared type encoding for a Foundation method, walking
/// the superclass chain.
fn foundation_method_types(state: &HleState, class: &str, selector: &str) -> Option<String> {
    if let Some(types) = basics_types(selector) {
        if class == "NSObject" {
            return Some(types.to_string());
        }
    }
    let mut current = Some(class.to_string());
    for _ in 0..32 {
        let name = current?;
        if let Some(class_id) = state.foundation.objc.class_id(&name) {
            if let Some(registered) = state.foundation.objc.class(class_id) {
                if let Some(method) = registered.methods.iter().find(|m| m.name == selector) {
                    return Some(method.types.clone());
                }
            }
        }
        current = state.superclass_of(&name);
    }
    basics_types(selector).map(|t| t.to_string())
}

fn convert_arg(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    enc: &str,
    cursor: &mut ArgCursor,
) -> FoundationValue {
    match enc.chars().next() {
        Some('@') => {
            let addr = cursor.next_int(call);
            if enc == "@?" {
                return FoundationValue::GuestAddr(addr);
            }
            match state.foundation_id_or_external(core, addr) {
                Some(id) => FoundationValue::Object(id),
                None => FoundationValue::Null,
            }
        }
        Some('#') => {
            let addr = cursor.next_int(call);
            if addr == 0 {
                return FoundationValue::Null;
            }
            let name = core.class_name(addr).unwrap_or("NSObject").to_string();
            FoundationValue::Object(state.foundation.external_object(addr, &name))
        }
        Some(':') => {
            let addr = cursor.next_int(call);
            FoundationValue::String(core.selector_name(addr).unwrap_or_default())
        }
        Some('c' | 'B') => FoundationValue::Bool(cursor.next_int(call) != 0),
        Some('C') => FoundationValue::Int(cursor.next_int(call) as u8 as i64),
        Some('s') => FoundationValue::Int(cursor.next_int(call) as i16 as i64),
        Some('S') => FoundationValue::Int(cursor.next_int(call) as u16 as i64),
        Some('i') => FoundationValue::Int(cursor.next_int(call) as i32 as i64),
        Some('I') => FoundationValue::Int(cursor.next_int(call) as u32 as i64),
        Some('f') => FoundationValue::Double(cursor.next_float(call) as f64),
        Some('d') => FoundationValue::Double(cursor.next_double(call)),
        Some('*') => {
            let addr = cursor.next_int(call);
            if addr == 0 {
                FoundationValue::Null
            } else {
                let text = core.read_cstr(addr).unwrap_or_default();
                FoundationValue::Object(state.foundation.nsstring(&text))
            }
        }
        Some('^') => FoundationValue::GuestAddr(cursor.next_int(call)),
        Some('{') => {
            let name = struct_name(enc).unwrap_or_default();
            match name.as_str() {
                "_NSRange" | "NSRange" => FoundationValue::Range {
                    location: cursor.next_int(call),
                    length: cursor.next_int(call),
                },
                "CGPoint" => {
                    FoundationValue::Point(cursor.next_double(call), cursor.next_double(call))
                }
                "CGSize" => {
                    FoundationValue::Size(cursor.next_double(call), cursor.next_double(call))
                }
                "CGRect" => FoundationValue::Rect(
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                ),
                "CGAffineTransform" => FoundationValue::Transform([
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                ]),
                "UIEdgeInsets" => FoundationValue::Insets(
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                    cursor.next_double(call),
                ),
                _ => FoundationValue::StructBytes(read_struct_bytes(core, call, enc, cursor)),
            }
        }
        Some('[') => FoundationValue::StructBytes(read_struct_bytes(core, call, enc, cursor)),
        Some('v') => FoundationValue::Null,
        _ => FoundationValue::Int(cursor.next_int(call) as i64),
    }
}

fn convert_foundation_args(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    types: Option<&str>,
) -> Vec<FoundationValue> {
    match types {
        Some(types) => {
            let (_, arg_types) = parse_method_types(types);
            let mut cursor = ArgCursor::new();
            arg_types
                .iter()
                .map(|enc| convert_arg(state, core, call, enc, &mut cursor))
                .collect()
        }
        None => {
            // No declared encoding: object-per-colon fallback.
            let count = call.selector.matches(':').count();
            let mut args = Vec::new();
            for i in 0..count.min(6) {
                match state.foundation_id_or_external(core, call.args.ints[i]) {
                    Some(id) => args.push(FoundationValue::Object(id)),
                    None => args.push(FoundationValue::Null),
                }
            }
            args
        }
    }
}

fn foundation_result(
    state: &mut HleState,
    core: &mut BridgeCore,
    value: FoundationValue,
    types: Option<&str>,
    call: &MsgCall,
) -> MsgSendResult {
    let return_type = types.map(|t| parse_method_types(t).0);
    match value {
        FoundationValue::Int(v) => MsgSendResult::Value(v as u64),
        FoundationValue::Double(d) => {
            if return_type.as_deref() == Some("f") {
                MsgSendResult::Float(d as f32)
            } else {
                MsgSendResult::Double(d)
            }
        }
        FoundationValue::Bool(b) => MsgSendResult::Value(u64::from(b)),
        FoundationValue::String(s) => match return_type.as_deref() {
            Some(":") => MsgSendResult::Value(core.intern_selector(&s)),
            Some("*") => {
                let id = state.foundation.nsstring(&s);
                MsgSendResult::Value(state.cstr_addr(core, id))
            }
            _ => {
                let id = state.foundation.nsstring(&s);
                state.object_result(core, id)
            }
        },
        FoundationValue::Object(id) => state.object_result(core, id),
        FoundationValue::Range { location, length } => MsgSendResult::Pair(location, length),
        FoundationValue::Point(x, y) => MsgSendResult::Point(x, y),
        FoundationValue::Size(w, h) => MsgSendResult::Size(w, h),
        FoundationValue::Rect(x, y, w, h) => MsgSendResult::Rect(x, y, w, h),
        FoundationValue::Transform(t) => {
            MsgSendResult::AffineTransform(t[0], t[1], t[2], t[3], t[4], t[5])
        }
        FoundationValue::Insets(t, l, b, r) => MsgSendResult::Rect(t, l, b, r),
        FoundationValue::GuestAddr(addr) => MsgSendResult::Value(addr),
        FoundationValue::Bytes(bytes) => {
            let id = state.foundation.nsdata(&bytes);
            state.object_result(core, id)
        }
        FoundationValue::StructBytes(bytes) => {
            if call.stret_dest != 0 && bytes.len() > 16 {
                let _ = core.write_bytes(call.stret_dest, &bytes);
                MsgSendResult::StructWritten
            } else {
                let mut pair = [0u8; 16];
                let take = bytes.len().min(16);
                pair[..take].copy_from_slice(&bytes[..take]);
                MsgSendResult::Pair(
                    u64::from_le_bytes(pair[..8].try_into().unwrap_or([0; 8])),
                    u64::from_le_bytes(pair[8..16].try_into().unwrap_or([0; 8])),
                )
            }
        }
        FoundationValue::Null => MsgSendResult::Value(0),
        FoundationValue::Void => MsgSendResult::Void,
    }
}

/// The failure return for a method whose error out-parameter
/// was just written: nil/false/0 by return type.
fn zero_result(core: &mut BridgeCore, types: Option<&str>, call: &MsgCall) -> MsgSendResult {
    let return_type = types.map(|t| parse_method_types(t).0);
    match return_type.as_deref() {
        Some("v") => MsgSendResult::Void,
        Some("d") | Some("f") => MsgSendResult::Double(0.0),
        Some(enc) if enc.starts_with('{') => {
            let name = struct_name(enc).unwrap_or_default();
            match name.as_str() {
                "_NSRange" | "NSRange" => MsgSendResult::Pair(u64::MAX, 0),
                "CGPoint" => MsgSendResult::Point(0.0, 0.0),
                "CGSize" => MsgSendResult::Size(0.0, 0.0),
                "CGRect" | "UIEdgeInsets" => MsgSendResult::Rect(0.0, 0.0, 0.0, 0.0),
                "CGAffineTransform" => {
                    MsgSendResult::AffineTransform(1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
                }
                _ => {
                    if call.stret_dest != 0 && type_size(enc) > 16 {
                        let size = type_size(enc);
                        let _ = core.write_bytes(call.stret_dest, &vec![0u8; size]);
                        MsgSendResult::StructWritten
                    } else {
                        MsgSendResult::Pair(0, 0)
                    }
                }
            }
        }
        _ => MsgSendResult::Value(0),
    }
}

/// Index of the NSError** argument ("error:") in a method, by
/// selector component and ^@ type.
fn error_arg_index(types: Option<&str>, selector: &str) -> Option<usize> {
    let types = types?;
    let (_, arg_types) = parse_method_types(types);
    let components: Vec<&str> = selector.split(':').collect();
    for (i, enc) in arg_types.iter().enumerate() {
        if enc == "^@" && components.get(i).map(|c| *c == "error").unwrap_or(false) {
            return Some(i);
        }
    }
    None
}

fn write_error_out(
    state: &mut HleState,
    core: &mut BridgeCore,
    args: &[FoundationValue],
    index: usize,
    error: Option<(String, i64, String)>,
) {
    let ptr = match args.get(index) {
        Some(FoundationValue::GuestAddr(addr)) => *addr,
        _ => return,
    };
    if ptr == 0 {
        return;
    }
    let addr = match error {
        Some((domain, code, description)) => {
            let id = state.foundation.make_error(&domain, code, Some(description));
            state.addr_of(core, id)
        }
        None => 0,
    };
    core.write_u64(ptr, addr);
}

fn foundation_dispatch(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    // Interceptions that call guest code run with the state
    // borrow released.
    if let Some(result) = foundation_guest_interception(cell, core, class, call) {
        let result = result?;
        foundation_post_dispatch(cell, core, class, call);
        return Ok(result);
    }
    let result = {
        let mut state = cell.borrow_mut();
        foundation_state_dispatch(&mut state, core, class, call)
    }?;
    foundation_post_dispatch(cell, core, class, call);
    Ok(result)
}

fn foundation_state_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    let types = foundation_method_types(state, class, selector);
    if let Some(result) = foundation_interception(state, core, class, call, types.as_deref()) {
        return result;
    }
    // NSMutableData mutableBytes: guest writes through the
    // slot must land in the Foundation object before any
    // other message observes it.
    if !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            sync_mutable_data_in(state, core, id);
        }
    }
    let args = convert_foundation_args(state, core, call, types.as_deref());
    let result = if call.is_class_method {
        state.foundation.send_class_message(class, selector, &args)
    } else {
        let id = match state.foundation_id_of(core, call.object_addr) {
            Some(id) => id,
            None => match state.foundation_id_or_external(core, call.object_addr) {
                Some(id) => id,
                None => return Err(unknown_selector(&call.class, selector)),
            },
        };
        state.foundation.send_message(class, selector, id, &args)
    };
    match result {
        Ok(value) => {
            if let Some(index) = error_arg_index(types.as_deref(), selector) {
                write_error_out(state, core, &args, index, None);
            }
            write_aux_out_params(state, core, class, call, &args);
            // An init-family message on a guest object returns
            // the guest object itself.
            if is_init_selector(selector) && is_guest_receiver(core, call) {
                return Ok(MsgSendResult::Value(call.object_addr));
            }
            Ok(foundation_result(state, core, value, types.as_deref(), call))
        }
        Err(foundation::FoundationError::Cocoa {
            domain,
            code,
            description,
        }) => {
            if let Some(index) = error_arg_index(types.as_deref(), selector) {
                write_error_out(state, core, &args, index, Some((domain, code, description)));
                return Ok(zero_result(core, types.as_deref(), call));
            }
            if let Some(index) = selector
                .split(':')
                .position(|component| component == "errorDescription")
            {
                if let Some(FoundationValue::GuestAddr(ptr)) = args.get(index) {
                    if *ptr != 0 {
                        let text_id = state.foundation.nsstring(&description);
                        let addr = state.addr_of(core, text_id);
                        core.write_u64(*ptr, addr);
                    }
                }
                return Ok(zero_result(core, types.as_deref(), call));
            }
            Err(BridgeError::Dispatch(format!(
                "foundation {class} {selector}: {domain} error {code}: {description}"
            )))
        }
        Err(foundation::FoundationError::NoMethod { .. })
        | Err(foundation::FoundationError::UnknownSelector(_)) => {
            Err(unknown_selector(&call.class, selector))
        }
        Err(foundation::FoundationError::UnknownClass(name)) => {
            Err(BridgeError::UnknownClass(name))
        }
        Err(e) => Err(BridgeError::Dispatch(format!(
            "foundation {class} {selector}: {e}"
        ))),
    }
}

/// Out-parameters written after a successful Foundation call
/// beyond the generic error: write (usedEncoding:, format:,
/// isDirectory:, resultingItemURL:).
fn write_aux_out_params(
    state: &mut HleState,
    core: &mut BridgeCore,
    _class: &str,
    call: &MsgCall,
    args: &[FoundationValue],
) {
    let selector = call.selector.as_str();
    if selector == "URLByResolvingBookmarkData:options:relativeToURL:bookmarkDataIsStale:error:" {
        if call.args.ints[3] != 0 {
            let _ = core.write_bytes(call.args.ints[3], &[0u8]);
        }
    }
    let guest_addr = |index: usize| -> u64 {
        match args.get(index) {
            Some(FoundationValue::GuestAddr(addr)) => *addr,
            _ => 0,
        }
    };
    if selector.contains("usedEncoding:") {
        // initWithContentsOfFile:usedEncoding:error: (path at 0)
        // or initWithContentsOfURL:usedEncoding:error:.
        let encoding = match args.first() {
            Some(FoundationValue::Object(id)) => {
                if selector.contains("ContentsOfURL:") {
                    state.foundation.encoding_of_url(*id)
                } else {
                    let path = state.foundation.string_value(*id).unwrap_or_default();
                    state.foundation.encoding_of_file(&path)
                }
            }
            _ => 4,
        };
        let ptr = guest_addr(1);
        if ptr != 0 {
            core.write_u64(ptr, encoding);
        }
    }
    if selector == "fileExistsAtPath:isDirectory:" {
        let ptr = guest_addr(1);
        if ptr != 0 {
            let path = match args.first() {
                Some(FoundationValue::Object(id)) => {
                    state.foundation.string_value(*id).unwrap_or_default()
                }
                _ => String::new(),
            };
            let is_dir = state.foundation.file_is_directory(&path);
            core.write_u64(ptr, u64::from(is_dir));
        }
    }
    if selector.starts_with("replaceItemAtURL:") {
        // resultingItemURL: is argument 4.
        let ptr = guest_addr(4);
        if ptr != 0 {
            core.write_u64(ptr, call.args.ints[0]);
        }
    }
    if selector.starts_with("trashItemAtURL:") {
        let ptr = guest_addr(1);
        if ptr != 0 {
            core.write_u64(ptr, 0);
        }
    }
    if selector.contains("format:") && selector.contains("propertyList") {
        // propertyListWithData:options:format:error: format at 2;
        // propertyListFromData:mutabilityOption:format:... at 2.
        let ptr = guest_addr(2);
        if ptr != 0 {
            let format = match args.first() {
                Some(FoundationValue::Object(id)) => {
                    let bytes = state.foundation.data_value(*id).unwrap_or_default();
                    plist_format_of(&bytes)
                }
                _ => 100,
            };
            core.write_u64(ptr, format);
        }
    }
}

fn plist_format_of(bytes: &[u8]) -> u64 {
    if bytes.starts_with(b"bplist00") {
        200
    } else if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<plist") {
        100
    } else {
        1
    }
}


// --- Foundation interceptions (bridge-implemented selectors) ---

/// State-only interceptions: guest-memory selectors the
/// Foundation dispatch cannot implement itself.
fn sync_mutable_data_in(state: &mut HleState, core: &mut BridgeCore, id: ObjectId) {
    if let Some((addr, len)) = state.mutable_data_slots.get(&id).copied() {
        if len > 0 {
            let bytes = core.read_bytes(addr, len).unwrap_or_default();
            if bytes.len() == len {
                state.foundation.set_data_bytes(id, bytes);
            }
        }
    }
}

fn foundation_interception(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    types: Option<&str>,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;

    // Format-string selectors: expand variadic arguments,
    // format in Foundation, then dispatch with the formatted
    // string as the single argument.
    if matches!(
        selector,
        "stringWithFormat:" | "initWithFormat:" | "stringByAppendingFormat:" | "appendFormat:"
    ) {
        let mut cursor = ValueCursor::stack(call);
        return Some(finish_format_call(state, core, class, call, &mut cursor));
    }
    if selector == "initWithFormat:arguments:" {
        let mut cursor = ValueCursor::va_list(core, ints[1]);
        return Some(finish_format_call(state, core, class, call, &mut cursor));
    }
    if selector == "initWithFormat:locale:arguments:" {
        let mut cursor = ValueCursor::va_list(core, ints[2]);
        return Some(finish_format_call(state, core, class, call, &mut cursor));
    }
    if selector == "predicateWithFormat:" {
        let mut cursor = ValueCursor::stack(call);
        return Some(finish_predicate_format(state, core, call, &mut cursor));
    }
    if selector == "predicateWithFormat:arguments:" {
        let mut cursor = ValueCursor::va_list(core, ints[1]);
        return Some(finish_predicate_format(state, core, call, &mut cursor));
    }

    // String constructors that read guest memory.
    if matches!(
        selector,
        "initWithCharacters:length:"
            | "stringWithCharacters:length:"
            | "initWithCharactersNoCopy:length:freeWhenDone:"
            | "initWithUTF8String:"
            | "stringWithUTF8String:"
            | "initWithCString:"
            | "stringWithCString:"
            | "initWithCString:encoding:"
            | "stringWithCString:encoding:"
            | "initWithBytes:length:encoding:"
            | "initWithBytesNoCopy:length:encoding:freeWhenDone:"
    ) && (class == "NSString" || class == "NSMutableString")
    {
        let text = match selector {
            "initWithCharacters:length:"
            | "stringWithCharacters:length:"
            | "initWithCharactersNoCopy:length:freeWhenDone:" => {
                let count = ints[1].min(1 << 24) as usize;
                let bytes = core.read_bytes(ints[0], count * 2).unwrap_or_default();
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                Some(String::from_utf16_lossy(&units))
            }
            "initWithUTF8String:" | "stringWithUTF8String:" => core.read_cstr(ints[0]).ok(),
            "initWithCString:encoding:" | "stringWithCString:encoding:" => {
                let bytes = read_cstr_bytes(core, ints[0]);
                state.foundation.decode_string_bytes(&bytes, ints[1] as i64)
            }
            "initWithCString:" | "stringWithCString:" => {
                let bytes = read_cstr_bytes(core, ints[0]);
                state.foundation.decode_string_bytes(&bytes, 30)
            }
            _ => {
                let len = ints[1].min(1 << 26) as usize;
                let bytes = core.read_bytes(ints[0], len).unwrap_or_default();
                state.foundation.decode_string_bytes(&bytes, ints[2] as i64)
            }
        };
        return Some(Ok(match text {
            Some(text) => {
                let id = make_string_object(state, class, &text);
                state.object_result(core, id)
            }
            None => MsgSendResult::Value(0),
        }));
    }

    // Data constructors that read guest memory.
    if matches!(
        selector,
        "initWithBytes:length:"
            | "dataWithBytes:length:"
            | "initWithBytesNoCopy:length:"
            | "dataWithBytesNoCopy:length:"
            | "initWithBytesNoCopy:length:freeWhenDone:"
            | "dataWithBytesNoCopy:length:freeWhenDone:"
    ) && (class == "NSData" || class == "NSMutableData")
    {
        let len = ints[1].min(1 << 28) as usize;
        let bytes = core.read_bytes(ints[0], len).unwrap_or_default();
        let id = if class == "NSMutableData" {
            state.foundation.make_mutable_data(bytes)
        } else {
            state.foundation.make_data(bytes)
        };
        return Some(Ok(state.object_result(core, id)));
    }

    // Argument transforms: pointer+length and buffers become
    // expanded Foundation arguments.
    let transformed: Option<Vec<FoundationValue>> = match selector {
        "appendBytes:length:" => {
            let len = ints[1].min(1 << 28) as usize;
            Some(vec![FoundationValue::Bytes(
                core.read_bytes(ints[0], len).unwrap_or_default(),
            )])
        }
        "replaceBytesInRange:withBytes:" => {
            let len = ints[1].min(1 << 28) as usize;
            Some(vec![
                FoundationValue::Range {
                    location: ints[0],
                    length: ints[1],
                },
                FoundationValue::Bytes(core.read_bytes(ints[2], len).unwrap_or_default()),
            ])
        }
        "replaceBytesInRange:withBytes:length:" => {
            let len = ints[3].min(1 << 28) as usize;
            Some(vec![
                FoundationValue::Range {
                    location: ints[0],
                    length: ints[1],
                },
                FoundationValue::Bytes(core.read_bytes(ints[2], len).unwrap_or_default()),
            ])
        }
        "initWithUUIDBytes:" => Some(vec![FoundationValue::Bytes(
            core.read_bytes(ints[0], 16).unwrap_or_default(),
        )]),
        "initWithObjects:count:" | "arrayWithObjects:count:" => {
            Some(expand_object_buffer(state, core, ints[0], ints[1]))
        }
        "initWithObjects:forKeys:count:" | "dictionaryWithObjects:forKeys:count:" => {
            let objects = expand_object_buffer(state, core, ints[0], ints[2]);
            let keys = expand_object_buffer(state, core, ints[1], ints[2]);
            let mut args = Vec::new();
            for (object, key) in objects.into_iter().zip(keys) {
                args.push(object);
                args.push(key);
            }
            Some(args)
        }
        "initWithIndexes:length:" => {
            let count = ints[1].min(1 << 24) as usize;
            let bytes = core.read_bytes(ints[0], count * 8).unwrap_or_default();
            Some(
                bytes
                    .chunks_exact(8)
                    .map(|c| FoundationValue::Int(u64::from_le_bytes(c.try_into().unwrap_or([0; 8])) as i64))
                    .collect(),
            )
        }
        "initWithBytes:objCType:" | "valueWithBytes:objCType:" => {
            let type_text = core.read_cstr(ints[1]).unwrap_or_default();
            let size = type_size(&type_text).min(1 << 20);
            let bytes = core.read_bytes(ints[0], size).unwrap_or_default();
            let type_id = state.foundation.nsstring(&type_text);
            Some(vec![
                FoundationValue::Bytes(bytes),
                FoundationValue::Object(type_id),
            ])
        }
        "arrayWithObjects:" | "initWithObjects:" | "dictionaryWithObjectsAndKeys:" => {
            Some(expand_variadic_objects(state, core, call))
        }
        _ => None,
    };
    if let Some(args) = transformed {
        return Some(dispatch_foundation_args(state, core, class, call, &args, types));
    }

    // NSString memory-out selectors.
    if (class == "NSString" || class == "NSMutableString") && !call.is_class_method {
        let receiver_id = state.foundation_id_of(core, call.object_addr);
        if let Some(result) = nsstring_memory_out(state, core, call, receiver_id) {
            return Some(result);
        }
    }
    if selector == "availableStringEncodings" && class == "NSString" {
        if state.encodings_addr == 0 {
            let mut bytes = Vec::new();
            for encoding in foundation::wave1::AVAILABLE_ENCODINGS {
                bytes.extend_from_slice(&encoding.to_le_bytes());
            }
            bytes.extend_from_slice(&0u64.to_le_bytes());
            state.encodings_addr = core.data_slot(&bytes);
        }
        return Some(Ok(MsgSendResult::Value(state.encodings_addr)));
    }

    // NSData bytes accessors.
    if (class == "NSData" || class == "NSMutableData") && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            match selector {
                "bytes" => {
                    let bytes = state.foundation.data_value(id).unwrap_or_default();
                    let cached = state.data_ptrs.get(&id).cloned();
                    let addr = match cached {
                        Some((addr, cached_bytes)) if cached_bytes == bytes => addr,
                        _ => {
                            let addr = if bytes.is_empty() {
                                core.data_slot(&[0])
                            } else {
                                core.data_slot(&bytes)
                            };
                            state.data_ptrs.insert(id, (addr, bytes));
                            addr
                        }
                    };
                    return Some(Ok(MsgSendResult::Value(addr)));
                }
                "getBytes:length:" => {
                    let bytes = state.foundation.data_value(id).unwrap_or_default();
                    let count = (ints[1] as usize).min(bytes.len());
                    let _ = core.write_bytes(ints[0], &bytes[..count]);
                    return Some(Ok(MsgSendResult::Void));
                }
                "getBytes:range:" => {
                    let bytes = state.foundation.data_value(id).unwrap_or_default();
                    let start = (ints[1] as usize).min(bytes.len());
                    let count = (ints[2] as usize).min(bytes.len() - start);
                    let _ = core.write_bytes(ints[0], &bytes[start..start + count]);
                    return Some(Ok(MsgSendResult::Void));
                }
                _ => {}
            }
        }
    }

    // Value byte extraction.
    if selector == "getValue:size:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let bytes = match class {
                "NSNumber" | "NSDecimalNumber" => state.foundation.number_value_bytes(id),
                "NSValue" => state.foundation.value_payload_bytes(id),
                _ => None,
            };
            if let Some(bytes) = bytes {
                let size = (ints[1] as usize).min(bytes.len());
                let _ = core.write_bytes(ints[0], &bytes[..size]);
                return Some(Ok(MsgSendResult::Void));
            }
        }
    }
    if selector == "getValue:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let bytes = match class {
                "NSNumber" | "NSDecimalNumber" => state.foundation.number_value_bytes(id),
                "NSValue" => state.foundation.value_payload_bytes(id),
                _ => None,
            };
            if let Some(bytes) = bytes {
                let _ = core.write_bytes(ints[0], &bytes);
                return Some(Ok(MsgSendResult::Void));
            }
        }
    }
    if selector == "getUUIDBytes:" && class == "NSUUID" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            if let Some(bytes) = state.foundation.uuid_bytes(id) {
                let _ = core.write_bytes(ints[0], &bytes);
                return Some(Ok(MsgSendResult::Void));
            }
        }
    }
    if selector == "getIndexes:maxCount:inIndexRange:" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let indexes = state
                .foundation
                .index_set_indexes(id, Some((ints[2], ints[3])));
            let count = (ints[1] as usize).min(indexes.len());
            let mut bytes = Vec::new();
            for index in &indexes[..count] {
                bytes.extend_from_slice(&index.to_le_bytes());
            }
            let _ = core.write_bytes(ints[0], &bytes);
            return Some(Ok(MsgSendResult::Value(count as u64)));
        }
    }

    // Attributed-string range out-parameters.
    if matches!(
        selector,
        "attributesAtIndex:effectiveRange:"
            | "attribute:atIndex:effectiveRange:"
            | "attributesAtIndex:longestEffectiveRange:inRange:"
            | "attribute:atIndex:longestEffectiveRange:inRange:"
    ) {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            return Some(attributed_range_call(state, core, class, call, id, types));
        }
    }

    // Scanner out-parameters.
    if class == "NSScanner" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            if let Some(result) = scanner_call(state, core, call, id) {
                return Some(result);
            }
        }
    }

    // Invocation argument memory.
    if class == "NSInvocation" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            if let Some(result) = invocation_memory_call(state, core, call, id) {
                return Some(result);
            }
        }
    }

    if selector == "decodeBytesForKey:returnedLength:" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let key = state.foundation_id_of(core, ints[0]);
            let args = match key {
                Some(key) => vec![FoundationValue::Object(key)],
                None => vec![FoundationValue::Null],
            };
            let result = state.foundation.send_message(class, selector, id, &args);
            return Some(Ok(match result {
                Ok(FoundationValue::Bytes(bytes)) => {
                    if ints[1] != 0 {
                        core.write_u64(ints[1], bytes.len() as u64);
                    }
                    MsgSendResult::Value(core.data_slot(&bytes))
                }
                _ => MsgSendResult::Value(0),
            }));
        }
    }

    // Streams.
    if matches!(class, "NSStream" | "NSInputStream" | "NSOutputStream") {
        if let Some(result) = stream_call(state, core, class, call) {
            return Some(result);
        }
    }

    // Formatter object-value out-parameters.
    if selector == "getObjectValue:forString:errorDescription:" {
        if ints[2] != 0 {
            let text = state.foundation.nsstring("Invalid format");
            let addr = state.addr_of(core, text);
            core.write_u64(ints[2], addr);
        }
        return Some(Ok(MsgSendResult::Value(0)));
    }
    if selector == "getObjectValue:forString:range:error:"
        && matches!(class, "NSDateFormatter" | "NSNumberFormatter" | "NSISO8601DateFormatter")
    {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            return Some(formatter_object_value(state, core, class, call, id));
        }
    }

    // Calendar range out-parameters.
    if selector == "rangeOfUnit:startDate:interval:forDate:" && class == "NSCalendar" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let date = state
                .foundation_id_of(core, ints[3])
                .and_then(|d| state.foundation.date_value(d).ok())
                .unwrap_or(0.0);
            return Some(Ok(
                match state.foundation.calendar_range_start_interval(id, date, ints[0] as i64) {
                    Some((start, interval)) => {
                        if ints[1] != 0 {
                            let start_id = state.foundation.make_date_reference(start);
                            let addr = state.addr_of(core, start_id);
                            core.write_u64(ints[1], addr);
                        }
                        if ints[2] != 0 {
                            core.write_u64(ints[2], interval.to_bits());
                        }
                        MsgSendResult::Value(1)
                    }
                    None => MsgSendResult::Value(0),
                },
            ));
        }
    }
    if selector == "nextWeekendStartDate:interval:options:afterDate:" && class == "NSCalendar" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let date = state
                .foundation_id_of(core, ints[3])
                .and_then(|d| state.foundation.date_value(d).ok())
                .unwrap_or(0.0);
            return Some(Ok(match state.foundation.calendar_weekend_range(id, date) {
                Some((start, interval)) => {
                    if ints[0] != 0 {
                        let start_id = state.foundation.make_date_reference(start);
                        let addr = state.addr_of(core, start_id);
                        core.write_u64(ints[0], addr);
                    }
                    if ints[1] != 0 {
                        core.write_u64(ints[1], interval.to_bits());
                    }
                    MsgSendResult::Value(1)
                }
                None => MsgSendResult::Value(0),
            }));
        }
    }

    // Linguistic tagger out-parameters.
    if selector == "tagAtIndex:scheme:tokenRange:" && class == "NSLinguisticTagger" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let scheme = state
                .foundation_id_of(core, ints[1])
                .and_then(|s| state.foundation.string_value(s))
                .unwrap_or_default();
            return Some(Ok(
                match state.foundation.tagger_token_at(id, ints[0], &scheme) {
                    Some((tag, (location, length))) => {
                        if ints[2] != 0 {
                            core.write_u64(ints[2], location);
                            core.write_u64(ints[2] + 8, length);
                        }
                        let tag_id = state.foundation.nsstring(&tag);
                        state.object_result(core, tag_id)
                    }
                    None => MsgSendResult::Value(0),
                },
            ));
        }
    }
    if selector == "tagsInRange:scheme:options:tokenRanges:" && class == "NSLinguisticTagger" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let scheme = state
                .foundation_id_of(core, ints[2])
                .and_then(|s| state.foundation.string_value(s))
                .unwrap_or_default();
            let tags = state
                .foundation
                .tagger_tags_in_range(id, (ints[0], ints[1]), &scheme);
            let mut tag_ids = Vec::new();
            let mut range_ids = Vec::new();
            for (tag, (location, length)) in &tags {
                tag_ids.push(state.foundation.nsstring(tag));
                let value = state.foundation.send_class_message(
                    "NSValue",
                    "valueWithRange:",
                    &[FoundationValue::Range {
                        location: *location,
                        length: *length,
                    }],
                );
                if let Ok(FoundationValue::Object(value_id)) = value {
                    range_ids.push(value_id);
                }
            }
            if ints[3] != 0 {
                let ranges_id = state.foundation.nsarray(&range_ids);
                let addr = state.addr_of(core, ranges_id);
                core.write_u64(ints[3], addr);
            }
            let tags_id = state.foundation.nsarray(&tag_ids);
            return Some(Ok(state.object_result(core, tags_id)));
        }
    }

    // Regex checking-result construction from a range buffer.
    if selector == "regularExpressionCheckingResultWithRanges:count:regularExpression:"
        && class == "NSTextCheckingResult"
    {
        let count = ints[1].min(256) as usize;
        let bytes = core.read_bytes(ints[0], count * 16).unwrap_or_default();
        let mut ranges = Vec::new();
        for chunk in bytes.chunks_exact(16) {
            let location = u64::from_le_bytes(chunk[..8].try_into().unwrap_or([0; 8]));
            let length = u64::from_le_bytes(chunk[8..].try_into().unwrap_or([0; 8]));
            ranges.push((location, length));
        }
        let regex = state.foundation_id_of(core, ints[2]);
        return Some(Ok(match regex {
            Some(regex) => {
                let id = state.foundation.make_regex_checking_result(ranges, regex);
                state.object_result(core, id)
            }
            None => MsgSendResult::Value(0),
        }));
    }

    // NSURL resource-value out-parameter.
    if selector == "getResourceValue:forKey:error:" && class == "NSURL" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let args = convert_foundation_args(state, core, call, types);
            let result = state.foundation.send_message(class, selector, id, &args);
            return Some(Ok(match result {
                Ok(FoundationValue::Object(value)) => {
                    if ints[0] != 0 {
                        let addr = state.addr_of(core, value);
                        core.write_u64(ints[0], addr);
                    }
                    if let Some(index) = error_arg_index(types, selector) {
                        write_error_out(state, core, &args, index, None);
                    }
                    MsgSendResult::Value(1)
                }
                Ok(_) => MsgSendResult::Value(0),
                Err(foundation::FoundationError::Cocoa {
                    domain,
                    code,
                    description,
                }) => {
                    if let Some(index) = error_arg_index(types, selector) {
                        write_error_out(
                            state,
                            core,
                            &args,
                            index,
                            Some((domain, code, description)),
                        );
                    }
                    MsgSendResult::Value(0)
                }
                Err(_) => MsgSendResult::Value(0),
            }));
        }
    }

    // Coder value coding reads/writes guest memory by type.
    if selector == "encodeValueOfObjCType:at:" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let type_text = core.read_cstr(ints[0]).unwrap_or_default();
            let size = type_size(&type_text).min(1 << 20);
            let bytes = core.read_bytes(ints[1], size).unwrap_or_default();
            state.foundation.coder_encode_value(id, bytes);
            return Some(Ok(MsgSendResult::Void));
        }
    }
    if selector == "decodeValueOfObjCType:at:" {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let type_text = core.read_cstr(ints[0]).unwrap_or_default();
            let size = type_size(&type_text).min(1 << 20);
            let bytes = match state.foundation.coder_decode_value(id) {
                Some(foundation::wave1::ArchivedField::Bytes(bytes)) => bytes,
                Some(foundation::wave1::ArchivedField::Int(v)) => v.to_le_bytes().to_vec(),
                Some(foundation::wave1::ArchivedField::Double(d)) => d.to_le_bytes().to_vec(),
                Some(foundation::wave1::ArchivedField::Bool(b)) => vec![u8::from(b)],
                Some(foundation::wave1::ArchivedField::Object(Some(object))) => {
                    state.addr_of(core, object).to_le_bytes().to_vec()
                }
                _ => vec![0u8; size],
            };
            let mut out = bytes;
            out.resize(size, 0);
            let _ = core.write_bytes(ints[1], &out);
            return Some(Ok(MsgSendResult::Void));
        }
    }

    // KVC validation writes the (unchanged) value back.
    if matches!(selector, "validateValue:forKey:error:" | "validateValue:forKeyPath:error:") {
        if ints[0] != 0 {
            let current = core.read_u64(ints[0]).unwrap_or(0);
            core.write_u64(ints[0], current);
        }
        if let Some(index) = error_arg_index(types, selector) {
            let args = convert_foundation_args(state, core, call, types);
            write_error_out(state, core, &args, index, None);
        }
        return Some(Ok(MsgSendResult::Value(1)));
    }

    if selector == "getCFRunLoop" && class == "NSRunLoop" {
        if state.cf_runloop_addr == 0 {
            state.cf_runloop_addr = core.data_slot(&[0u8; 16]);
        }
        return Some(Ok(MsgSendResult::Value(state.cf_runloop_addr)));
    }

    // NSArray object-buffer extraction.
    if matches!(selector, "getObjects:range:" | "getObjects:") && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let items = state.foundation.bridge_array_items(id);
            let (start, count) = if selector == "getObjects:range:" {
                (ints[1] as usize, ints[2] as usize)
            } else {
                (0, items.len())
            };
            let start = start.min(items.len());
            let count = count.min(items.len() - start);
            let mut bytes = Vec::new();
            for item in &items[start..start + count] {
                let addr = state.addr_of(core, *item);
                bytes.extend_from_slice(&addr.to_le_bytes());
            }
            let _ = core.write_bytes(ints[0], &bytes);
            return Some(Ok(MsgSendResult::Void));
        }
    }

    // cStringUsingEncoding: pointer to encoded bytes.
    if selector == "cStringUsingEncoding:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            if let Some(text) = state.foundation.string_value(id) {
                return Some(Ok(match state
                    .foundation
                    .encode_string_bytes(&text, ints[0] as i64, false)
                {
                    Some(mut bytes) => {
                        bytes.push(0);
                        MsgSendResult::Value(core.data_slot(&bytes))
                    }
                    None => MsgSendResult::Value(0),
                }));
            }
        }
    }

    // NSMutableData mutableBytes: a writable slot kept in
    // sync with the Foundation object.
    if selector == "mutableBytes" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            sync_mutable_data_in(state, core, id);
            let bytes = state.foundation.data_value(id).unwrap_or_default();
            let slot = match state.mutable_data_slots.get(&id).copied() {
                Some((addr, len)) if len == bytes.len() && !bytes.is_empty() => {
                    let _ = core.write_bytes(addr, &bytes);
                    addr
                }
                _ => {
                    let addr = core.data_slot(if bytes.is_empty() { &[0u8] } else { &bytes });
                    state.mutable_data_slots.insert(id, (addr, bytes.len()));
                    addr
                }
            };
            return Some(Ok(MsgSendResult::Value(slot)));
        }
    }

    // NSDictionary buffer extraction.
    if matches!(selector, "getObjects:andKeys:" | "getObjects:andKeys:count:")
        && !call.is_class_method
    {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let keys = state.foundation.bridge_dict_keys(id);
            let count = if selector == "getObjects:andKeys:count:" {
                (ints[2] as usize).min(keys.len())
            } else {
                keys.len()
            };
            let mut object_bytes = Vec::new();
            let mut key_bytes = Vec::new();
            for key in &keys[..count] {
                let value = state.foundation.send_message(
                    class,
                    "objectForKey:",
                    id,
                    &[FoundationValue::Object(*key)],
                );
                let value_addr = match value {
                    Ok(FoundationValue::Object(value_id)) => state.addr_of(core, value_id),
                    _ => 0,
                };
                object_bytes.extend_from_slice(&value_addr.to_le_bytes());
                key_bytes.extend_from_slice(&state.addr_of(core, *key).to_le_bytes());
            }
            let _ = core.write_bytes(ints[0], &object_bytes);
            let _ = core.write_bytes(ints[1], &key_bytes);
            return Some(Ok(MsgSendResult::Void));
        }
    }

    // NSIndexPath index extraction.
    if selector == "getIndexes:range:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let length = match state
                .foundation
                .send_message("NSIndexPath", "length", id, &[])
            {
                Ok(FoundationValue::Int(n)) => n.max(0) as u64,
                _ => 0,
            };
            let start = ints[1].min(length);
            let count = ints[2].min(length - start);
            let mut bytes = Vec::new();
            for position in start..start + count {
                let index = match state.foundation.send_message(
                    "NSIndexPath",
                    "indexAtPosition:",
                    id,
                    &[FoundationValue::Int(position as i64)],
                ) {
                    Ok(FoundationValue::Int(n)) => n as u64,
                    _ => 0,
                };
                bytes.extend_from_slice(&index.to_le_bytes());
            }
            let _ = core.write_bytes(ints[0], &bytes);
            return Some(Ok(MsgSendResult::Void));
        }
    }

    // applyTransform: updatedRange out-parameter.
    if selector == "applyTransform:reverse:range:updatedRange:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            let length_of = |state: &mut HleState| -> u64 {
                match state.foundation.send_message(
                    "NSMutableString",
                    "length",
                    id,
                    &[],
                ) {
                    Ok(FoundationValue::Int(n)) => n.max(0) as u64,
                    _ => 0,
                }
            };
            let before = length_of(state);
            let args = convert_foundation_args(state, core, call, types);
            let result = state.foundation.send_message(class, selector, id, &args);
            match result {
                Ok(value) => {
                    let after = length_of(state);
                    if ints[4] != 0 {
                        let new_len = after.saturating_sub(before.saturating_sub(ints[3]));
                        let mut bytes = Vec::new();
                        bytes.extend_from_slice(&ints[2].to_le_bytes());
                        bytes.extend_from_slice(&new_len.to_le_bytes());
                        let _ = core.write_bytes(ints[4], &bytes);
                    }
                    return Some(Ok(foundation_result(state, core, value, types, call)));
                }
                Err(e) => {
                    return Some(Err(BridgeError::Dispatch(format!(
                        "foundation {class} {selector}: {e}"
                    ))));
                }
            }
        }
    }

    // Fast enumeration.
    if selector == "countByEnumeratingWithState:objects:count:" && !call.is_class_method {
        if let Some(id) = state.foundation_id_of(core, call.object_addr) {
            return Some(fast_enumeration(state, core, class, call, id));
        }
    }

    None
}

fn make_string_object(state: &mut HleState, class: &str, text: &str) -> ObjectId {
    let id = state.foundation.nsstring(text);
    if class == "NSMutableString" {
        state
            .foundation
            .copy_object(id, true)
            .unwrap_or(id)
    } else {
        id
    }
}

fn read_cstr_bytes(core: &mut BridgeCore, addr: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    loop {
        let chunk = core.read_bytes(addr + offset as u64, 256).unwrap_or_default();
        if chunk.is_empty() {
            break;
        }
        if let Some(end) = chunk.iter().position(|b| *b == 0) {
            out.extend_from_slice(&chunk[..end]);
            break;
        }
        out.extend_from_slice(&chunk);
        offset += chunk.len();
        if offset > (1 << 24) {
            break;
        }
    }
    out
}

fn expand_object_buffer(
    state: &mut HleState,
    core: &mut BridgeCore,
    buffer: u64,
    count: u64,
) -> Vec<FoundationValue> {
    let count = count.min(1 << 20) as usize;
    let bytes = core.read_bytes(buffer, count * 8).unwrap_or_default();
    bytes
        .chunks_exact(8)
        .map(|c| {
            let addr = u64::from_le_bytes(c.try_into().unwrap_or([0; 8]));
            match state.foundation_id_or_external(core, addr) {
                Some(id) => FoundationValue::Object(id),
                None => FoundationValue::Null,
            }
        })
        .collect()
}

fn expand_variadic_objects(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Vec<FoundationValue> {
    // Darwin arm64 variadic arguments live on the stack.
    let mut addrs: Vec<u64> = Vec::new();
    for i in 0..8 {
        addrs.push(call.args.stack(i));
    }
    let mut args = Vec::new();
    for addr in addrs {
        if addr == 0 {
            break;
        }
        match state.foundation_id_or_external(core, addr) {
            Some(id) => args.push(FoundationValue::Object(id)),
            None => break,
        }
    }
    args
}

/// Dispatch with pre-built arguments (transformed calls),
/// sharing the generic result and error handling.
fn dispatch_foundation_args(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    args: &[FoundationValue],
    types: Option<&str>,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    let result = if call.is_class_method {
        state.foundation.send_class_message(class, selector, args)
    } else {
        let id = match state.foundation_id_of(core, call.object_addr) {
            Some(id) => id,
            None => match state.foundation_id_or_external(core, call.object_addr) {
                Some(id) => id,
                None => return Err(unknown_selector(&call.class, selector)),
            },
        };
        state.foundation.send_message(class, selector, id, args)
    };
    match result {
        Ok(value) => {
            if is_init_selector(selector) && is_guest_receiver(core, call) {
                return Ok(MsgSendResult::Value(call.object_addr));
            }
            Ok(foundation_result(state, core, value, types, call))
        }
        Err(foundation::FoundationError::NoMethod { .. })
        | Err(foundation::FoundationError::UnknownSelector(_)) => {
            Err(unknown_selector(&call.class, selector))
        }
        Err(e) => Err(BridgeError::Dispatch(format!(
            "foundation {class} {selector}: {e}"
        ))),
    }
}

// --- Format-string argument expansion ---

/// Variadic argument reader. Darwin arm64 passes variadic
/// arguments on the stack in 8-byte slots (floats promoted
/// to double), and va_list is a plain pointer to those slots.
enum ValueCursor<'a> {
    Stack {
        call: &'a MsgCall,
        index: usize,
    },
    Va {
        stack: u64,
    },
}

impl<'a> ValueCursor<'a> {
    fn stack(call: &'a MsgCall) -> Self {
        ValueCursor::Stack { call, index: 0 }
    }

    fn va_list(core: &mut BridgeCore, ptr: u64) -> Self {
        let _ = core;
        ValueCursor::Va { stack: ptr }
    }

    fn next_int(&mut self, core: &mut BridgeCore) -> u64 {
        match self {
            ValueCursor::Stack { call, index } => {
                let value = call.args.stack(*index);
                *index += 1;
                value
            }
            ValueCursor::Va { stack } => {
                let value = core.read_u64(*stack).unwrap_or(0);
                *stack += 8;
                value
            }
        }
    }

    fn next_double(&mut self, core: &mut BridgeCore) -> f64 {
        match self {
            ValueCursor::Stack { call, index } => {
                let value = f64::from_bits(call.args.stack(*index));
                *index += 1;
                value
            }
            ValueCursor::Va { stack } => {
                let value = core.read_f64(*stack).unwrap_or(0.0);
                *stack += 8;
                value
            }
        }
    }
}

/// Expand a format string's variadic arguments into
/// Foundation values, one per conversion (width stars
/// included as Int values, matching format_string).
fn expand_format_values(
    state: &mut HleState,
    core: &mut BridgeCore,
    format: &str,
    cursor: &mut ValueCursor,
) -> Vec<FoundationValue> {
    let chars: Vec<char> = format.chars().collect();
    let mut values = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] != '%' {
            i += 1;
            continue;
        }
        i += 1;
        if i < chars.len() && chars[i] == '%' {
            i += 1;
            continue;
        }
        // Flags and width.
        while i < chars.len() && "-+ #0".contains(chars[i]) {
            i += 1;
        }
        if i < chars.len() && chars[i] == '*' {
            values.push(FoundationValue::Int(cursor.next_int(core) as i32 as i64));
            i += 1;
        } else {
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
        }
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            if i < chars.len() && chars[i] == '*' {
                values.push(FoundationValue::Int(cursor.next_int(core) as i32 as i64));
                i += 1;
            } else {
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
            }
        }
        let mut long = false;
        while i < chars.len() && "lhqtzjL".contains(chars[i]) {
            if chars[i] == 'l' || chars[i] == 'q' || chars[i] == 'z' {
                long = true;
            }
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let conv = chars[i];
        i += 1;
        match conv {
            '@' => {
                let addr = cursor.next_int(core);
                match state.foundation_id_or_external(core, addr) {
                    Some(id) => values.push(FoundationValue::Object(id)),
                    None => values.push(FoundationValue::String("(null)".to_string())),
                }
            }
            'd' | 'i' => {
                let v = cursor.next_int(core);
                values.push(FoundationValue::Int(if long {
                    v as i64
                } else {
                    v as i32 as i64
                }));
            }
            'u' | 'x' | 'X' | 'o' => {
                let v = cursor.next_int(core);
                values.push(FoundationValue::Int(if long {
                    v as i64
                } else {
                    v as u32 as i64
                }));
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' | 'a' | 'A' => {
                values.push(FoundationValue::Double(cursor.next_double(core)));
            }
            's' => {
                let addr = cursor.next_int(core);
                values.push(FoundationValue::String(
                    core.read_cstr(addr).unwrap_or_default(),
                ));
            }
            'c' | 'C' => {
                values.push(FoundationValue::Int(cursor.next_int(core) as i32 as i64));
            }
            'p' => {
                values.push(FoundationValue::GuestAddr(cursor.next_int(core)));
            }
            _ => {
                values.push(FoundationValue::Int(cursor.next_int(core) as i64));
            }
        }
    }
    values
}

fn finish_format_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    cursor: &mut ValueCursor,
) -> Result<MsgSendResult, BridgeError> {
    let format = match state.foundation_id_of(core, call.args.ints[0]) {
        Some(id) => state.foundation.string_value(id).unwrap_or_default(),
        None => return Err(BridgeError::BadSelectorString),
    };
    let values = expand_format_values(state, core, &format, cursor);
    let formatted = state
        .foundation
        .format_string(&format, &values)
        .unwrap_or_default();
    let formatted_id = state.foundation.nsstring(&formatted);
    let args = vec![FoundationValue::Object(formatted_id)];
    dispatch_foundation_args(state, core, class, call, &args, None)
}

fn finish_predicate_format(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    cursor: &mut ValueCursor,
) -> Result<MsgSendResult, BridgeError> {
    let format = match state.foundation_id_of(core, call.args.ints[0]) {
        Some(id) => state.foundation.string_value(id).unwrap_or_default(),
        None => return Err(BridgeError::BadSelectorString),
    };
    let values = expand_format_values(state, core, &format, cursor);
    let mut boxed = Vec::new();
    for value in values {
        boxed.push(match value {
            FoundationValue::Object(id) => id,
            FoundationValue::Int(v) => state.foundation.nsnumber_int(v),
            FoundationValue::Double(d) => state.foundation.nsnumber_double(d),
            FoundationValue::String(s) => state.foundation.nsstring(&s),
            FoundationValue::GuestAddr(addr) => {
                let text = format!("0x{addr:x}");
                state.foundation.nsstring(&text)
            }
            _ => state.foundation.nsnull(),
        });
    }
    let array = state.foundation.nsarray(&boxed);
    let format_id = state.foundation.nsstring(&format);
    let result = state.foundation.send_class_message(
        "NSPredicate",
        "predicateWithFormat:argumentArray:",
        &[
            FoundationValue::Object(format_id),
            FoundationValue::Object(array),
        ],
    );
    match result {
        Ok(value) => Ok(foundation_result(state, core, value, None, call)),
        Err(e) => Err(BridgeError::Dispatch(format!("predicate format: {e}"))),
    }
}

// --- NSString memory-out selectors ---

fn nsstring_memory_out(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    receiver: Option<ObjectId>,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let id = receiver?;
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    let text = state.foundation.string_value(id)?;
    match selector {
        "getCharacters:range:" | "getCharacters:" => {
            let units: Vec<u16> = text.encode_utf16().collect();
            let (start, count) = if selector == "getCharacters:range:" {
                (ints[1] as usize, ints[2] as usize)
            } else {
                (0, units.len())
            };
            let start = start.min(units.len());
            let count = count.min(units.len() - start);
            let mut bytes = Vec::new();
            for unit in &units[start..start + count] {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            let _ = core.write_bytes(ints[0], &bytes);
            Some(Ok(MsgSendResult::Void))
        }
        "getCString:maxLength:encoding:" => {
            let encoded = state.foundation.encode_string_bytes(&text, ints[2] as i64, false);
            Some(Ok(match encoded {
                Some(bytes) if bytes.len() + 1 <= ints[1] as usize => {
                    let mut out = bytes;
                    out.push(0);
                    let _ = core.write_bytes(ints[0], &out);
                    MsgSendResult::Value(1)
                }
                _ => MsgSendResult::Value(0),
            }))
        }
        "getBytes:maxLength:usedLength:encoding:options:range:remainingRange:" => {
            Some(Ok(get_bytes_call(state, core, call, &text)))
        }
        "fileSystemRepresentation" => Some(Ok(MsgSendResult::Value(state.cstr_addr(core, id)))),
        "getFileSystemRepresentation:maxLength:" => {
            let bytes = text.as_bytes();
            Some(Ok(if bytes.len() + 1 <= ints[1] as usize {
                let mut out = bytes.to_vec();
                out.push(0);
                let _ = core.write_bytes(ints[0], &out);
                MsgSendResult::Value(1)
            } else {
                MsgSendResult::Value(0)
            }))
        }
        "getLineStart:end:contentsEnd:forRange:" => {
            let (start, end, contents_end) =
                state.foundation.string_line_range(id, (ints[3], ints[4]));
            if ints[0] != 0 {
                core.write_u64(ints[0], start);
            }
            if ints[1] != 0 {
                core.write_u64(ints[1], end);
            }
            if ints[2] != 0 {
                core.write_u64(ints[2], contents_end);
            }
            Some(Ok(MsgSendResult::Void))
        }
        "getParagraphStart:end:contentsEnd:forRange:" => {
            let (start, end, contents_end) =
                state.foundation.string_paragraph_range(id, (ints[3], ints[4]));
            if ints[0] != 0 {
                core.write_u64(ints[0], start);
            }
            if ints[1] != 0 {
                core.write_u64(ints[1], end);
            }
            if ints[2] != 0 {
                core.write_u64(ints[2], contents_end);
            }
            Some(Ok(MsgSendResult::Void))
        }
        "completePathIntoString:caseSensitive:matchesIntoArray:filterTypes:" => {
            Some(Ok(complete_path_call(state, core, call, &text)))
        }
        _ => None,
    }
}

fn get_bytes_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    text: &str,
) -> MsgSendResult {
    let ints = &call.args.ints;
    let max_length = ints[1] as usize;
    let encoding = ints[3];
    let options = ints[4];
    // range.length and the remainingRange pointer spill to
    // the stack (arguments 6 and 7).
    let range_location = ints[5];
    let range_length = call.args.stack(0);
    let remaining_ptr = call.args.stack(1);
    // The range substring in UTF-16 terms.
    let units: Vec<u16> = text.encode_utf16().collect();
    let start = (range_location as usize).min(units.len());
    let count = (range_length as usize).min(units.len() - start);
    let substring = String::from_utf16_lossy(&units[start..start + count]);
    let mut out: Vec<u8> = Vec::new();
    if options & 2 != 0 {
        // External representation: byte-order mark first.
        match encoding {
            10 | 24 => out.extend_from_slice(&[0xFF, 0xFE]),
            25 => out.extend_from_slice(&[0xFE, 0xFF]),
            30 | 31 => out.extend_from_slice(&[0xFF, 0xFE, 0x00, 0x00]),
            32 => out.extend_from_slice(&[0x00, 0x00, 0xFE, 0xFF]),
            4 => out.extend_from_slice(&[0xEF, 0xBB, 0xBF]),
            _ => {}
        }
        if out.len() > max_length {
            out.truncate(max_length);
        }
    }
    let lossy = options & 1 != 0;
    let mut consumed_units = 0usize;
    let mut complete = true;
    for ch in substring.chars() {
        let encoded = state
            .foundation
            .encode_string_bytes(&ch.to_string(), encoding as i64, lossy);
        match encoded {
            Some(bytes) if out.len() + bytes.len() <= max_length => {
                out.extend_from_slice(&bytes);
                consumed_units += ch.len_utf16();
            }
            _ => {
                complete = false;
                break;
            }
        }
    }
    let _ = core.write_bytes(ints[0], &out);
    if ints[2] != 0 {
        core.write_u64(ints[2], out.len() as u64);
    }
    if remaining_ptr != 0 {
        let remaining_location = range_location + consumed_units as u64;
        let remaining_length = range_length.saturating_sub(consumed_units as u64);
        core.write_u64(remaining_ptr, remaining_location);
        core.write_u64(remaining_ptr + 8, remaining_length);
    }
    MsgSendResult::Value(u64::from(complete))
}

fn complete_path_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    path: &str,
) -> MsgSendResult {
    let ints = &call.args.ints;
    let case_sensitive = ints[1] != 0;
    let (dir, prefix) = match path.rfind('/') {
        Some(pos) => (path[..pos + 1].to_string(), path[pos + 1..].to_string()),
        None => (String::new(), path.to_string()),
    };
    let dir_id = state.foundation.nsstring(if dir.is_empty() { "/" } else { &dir });
    let manager = state.foundation.send_class_message("NSFileManager", "defaultManager", &[]);
    let mut matches: Vec<String> = Vec::new();
    if let Ok(FoundationValue::Object(manager_id)) = manager {
        let listing = state.foundation.send_message(
            "NSFileManager",
            "contentsOfDirectoryAtPath:error:",
            manager_id,
            &[FoundationValue::Object(dir_id), FoundationValue::GuestAddr(0)],
        );
        if let Ok(FoundationValue::Object(array_id)) = listing {
            for item in state.foundation.bridge_array_items(array_id) {
                if let Some(name) = state.foundation.string_value(item) {
                    let hit = if case_sensitive {
                        name.starts_with(&prefix)
                    } else {
                        name.to_lowercase().starts_with(&prefix.to_lowercase())
                    };
                    if hit {
                        matches.push(name);
                    }
                }
            }
        }
    }
    // filterTypes: extensions to keep (nil keeps all).
    if let Some(filter_id) = state.foundation_id_of(core, ints[3]) {
        let extensions: Vec<String> = state
            .foundation
            .bridge_array_items(filter_id)
            .iter()
            .filter_map(|item| state.foundation.string_value(*item))
            .collect();
        if !extensions.is_empty() {
            matches.retain(|name| {
                let ext = name.rsplit('.').next().unwrap_or("");
                extensions.iter().any(|e| e == ext)
            });
        }
    }
    let completed_prefix = if matches.is_empty() {
        prefix.clone()
    } else {
        let mut common = matches[0].clone();
        for name in &matches[1..] {
            let mut next = String::new();
            for (a, b) in common.chars().zip(name.chars()) {
                let same = if case_sensitive {
                    a == b
                } else {
                    a.to_lowercase().eq(b.to_lowercase())
                };
                if same {
                    next.push(a);
                } else {
                    break;
                }
            }
            common = next;
        }
        common
    };
    let mut completed = format!("{dir}{completed_prefix}");
    if matches.len() == 1 {
        let full = format!("{dir}{}", matches[0]);
        if state.foundation.file_is_directory(&full) {
            completed = format!("{full}/");
        }
    }
    if ints[0] != 0 {
        let completed_id = state.foundation.nsstring(&completed);
        let addr = state.addr_of(core, completed_id);
        core.write_u64(ints[0], addr);
    }
    if ints[2] != 0 {
        let mut match_ids = Vec::new();
        for name in &matches {
            match_ids.push(state.foundation.nsstring(&format!("{dir}{name}")));
        }
        let array_id = state.foundation.nsarray(&match_ids);
        let addr = state.addr_of(core, array_id);
        core.write_u64(ints[2], addr);
    }
    MsgSendResult::Value(matches.len() as u64)
}

// --- Attributed-string range out-parameters ---

fn attributed_range_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    id: ObjectId,
    types: Option<&str>,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    let longest = selector.contains("longestEffectiveRange:");
    let (index, range_ptr, limit) = if selector.starts_with("attributesAtIndex:") {
        let index = ints[0];
        let limit = if longest {
            (ints[2], ints[3])
        } else {
            (0, u64::MAX)
        };
        (index, ints[1], limit)
    } else {
        let index = ints[1];
        let limit = if longest {
            (ints[3], ints[4])
        } else {
            (0, u64::MAX)
        };
        (index, ints[2], limit)
    };
    let args = convert_foundation_args(state, core, call, types);
    let result = state.foundation.send_message(class, selector, id, &args);
    let length = state
        .foundation
        .send_message(class, "length", id, &[])
        .ok()
        .and_then(|v| match v {
            FoundationValue::Int(n) => Some(n as u64),
            _ => None,
        })
        .unwrap_or(0);
    let limit = (limit.0, limit.1.min(length.saturating_sub(limit.0)));
    let mut range = (index.min(length), 0u64);
    if let Some((dict, location, run_length)) = state.foundation.attributed_run_at(id, index, limit)
    {
        range = (location, run_length);
        if longest {
            // Merge adjacent runs with equal attribute dicts.
            loop {
                let end = range.0 + range.1;
                if end >= limit.0 + limit.1 {
                    break;
                }
                match state.foundation.attributed_run_at(id, end, limit) {
                    Some((next_dict, next_location, next_length))
                        if next_location == end
                            && state.foundation.objects_equal(dict, next_dict) =>
                    {
                        range.1 += next_length;
                    }
                    _ => break,
                }
            }
        }
    } else if index < length {
        range = (index, 1);
    }
    if range_ptr != 0 {
        core.write_u64(range_ptr, range.0);
        core.write_u64(range_ptr + 8, range.1);
    }
    match result {
        Ok(value) => Ok(foundation_result(state, core, value, types, call)),
        Err(_) => Ok(MsgSendResult::Value(0)),
    }
}

// --- Scanner out-parameters ---

fn scanner_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    id: ObjectId,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    let string_scans = matches!(
        selector,
        "scanString:intoString:"
            | "scanCharactersFromSet:intoString:"
            | "scanUpToString:intoString:"
            | "scanUpToCharactersFromSet:intoString:"
    );
    let numeric_scans = matches!(
        selector,
        "scanInt:"
            | "scanInteger:"
            | "scanLongLong:"
            | "scanUnsignedLongLong:"
            | "scanFloat:"
            | "scanDouble:"
            | "scanHexInt:"
            | "scanHexLongLong:"
            | "scanHexFloat:"
            | "scanHexDouble:"
            | "scanDecimal:"
    );
    if !string_scans && !numeric_scans {
        return None;
    }
    let types = foundation_method_types(state, "NSScanner", selector);
    let args = convert_foundation_args(state, core, call, types.as_deref());
    let result = state
        .foundation
        .send_message("NSScanner", selector, id, &args);
    Some(Ok(match result {
        Ok(FoundationValue::Object(value)) => {
            if selector == "scanDecimal:" {
                if let Some(bytes) = state.foundation.decimal_struct_bytes_of(value) {
                    if ints[0] != 0 {
                        let _ = core.write_bytes(ints[0], &bytes);
                    }
                }
            } else if ints[1] != 0 {
                let addr = state.addr_of(core, value);
                core.write_u64(ints[1], addr);
            }
            MsgSendResult::Value(1)
        }
        Ok(FoundationValue::Int(v)) => {
            if ints[0] != 0 {
                match selector {
                    "scanInt:" | "scanHexInt:" => {
                        let _ = core.write_bytes(ints[0], &(v as u32).to_le_bytes());
                    }
                    _ => core.write_u64(ints[0], v as u64),
                }
            }
            MsgSendResult::Value(1)
        }
        Ok(FoundationValue::Double(d)) => {
            if ints[0] != 0 {
                match selector {
                    "scanFloat:" | "scanHexFloat:" => {
                        let _ = core.write_bytes(ints[0], &(d as f32).to_le_bytes());
                    }
                    _ => core.write_u64(ints[0], d.to_bits()),
                }
            }
            MsgSendResult::Value(1)
        }
        _ => MsgSendResult::Value(0),
    }))
}

// --- Invocation argument memory ---

fn invocation_memory_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    id: ObjectId,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let ints = &call.args.ints;
    match call.selector.as_str() {
        "setArgument:atIndex:" => {
            let index = ints[1] as usize;
            let enc = state.foundation.invocation_argument_type(id, index)?;
            let size = type_size(&enc).min(1 << 20);
            let bytes = core.read_bytes(ints[0], size).unwrap_or_default();
            state.foundation.invocation_set_argument(id, index, bytes);
            Some(Ok(MsgSendResult::Void))
        }
        "getArgument:atIndex:" => {
            let bytes = state.foundation.invocation_argument(id, ints[1] as usize);
            let _ = core.write_bytes(ints[0], &bytes);
            Some(Ok(MsgSendResult::Void))
        }
        "getReturnValue:" => {
            let bytes = state.foundation.invocation_return_value(id);
            let _ = core.write_bytes(ints[0], &bytes);
            Some(Ok(MsgSendResult::Void))
        }
        "setReturnValue:" => {
            let enc = state.foundation.invocation_return_type(id)?;
            let size = type_size(&enc).min(1 << 20);
            let bytes = core.read_bytes(ints[0], size).unwrap_or_default();
            state.foundation.invocation_set_return_value(id, bytes);
            Some(Ok(MsgSendResult::Void))
        }
        _ => None,
    }
}

// --- Streams ---

fn stream_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    if selector == "getStreamsToHostWithName:port:inputStream:outputStream:" && call.is_class_method
    {
        let host = state
            .foundation_id_of(core, ints[0])
            .and_then(|id| state.foundation.string_value(id))
            .unwrap_or_default();
        let (input, output) = state.foundation.make_host_streams(&host, ints[1] as i64);
        if ints[2] != 0 {
            let addr = state.addr_of(core, input);
            core.write_u64(ints[2], addr);
        }
        if ints[3] != 0 {
            let addr = state.addr_of(core, output);
            core.write_u64(ints[3], addr);
        }
        return Some(Ok(MsgSendResult::Void));
    }
    let id = state.foundation_id_of(core, call.object_addr)?;
    match selector {
        "open" => {
            let _ = state.foundation.send_message(class, selector, id, &[]);
            if let Some((host, port, _)) = state.foundation.stream_host_info(id) {
                if !state.tcp_streams.contains_key(&id) {
                    if let Ok(stream) = std::net::TcpStream::connect((host.as_str(), port as u16))
                    {
                        state.tcp_streams.insert(id, stream);
                    }
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "close" => {
            state.tcp_streams.remove(&id);
            let _ = state.foundation.send_message(class, selector, id, &[]);
            Some(Ok(MsgSendResult::Void))
        }
        "read:maxLength:" => {
            if let Some(stream) = state.tcp_streams.get_mut(&id) {
                use std::io::Read;
                let mut buffer = vec![0u8; (ints[1] as usize).min(1 << 20)];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let _ = core.write_bytes(ints[0], &buffer[..read]);
                return Some(Ok(MsgSendResult::Value(read as u64)));
            }
            Some(Ok(
                match state.foundation.stream_read_bytes(id, ints[1] as usize) {
                    Ok(bytes) => {
                        let _ = core.write_bytes(ints[0], &bytes);
                        MsgSendResult::Value(bytes.len() as u64)
                    }
                    Err(_) => MsgSendResult::Value(u64::MAX),
                },
            ))
        }
        "write:maxLength:" => {
            let bytes = core
                .read_bytes(ints[0], (ints[1] as usize).min(1 << 20))
                .unwrap_or_default();
            if let Some(stream) = state.tcp_streams.get_mut(&id) {
                use std::io::Write;
                let written = stream.write(&bytes).unwrap_or(0);
                return Some(Ok(MsgSendResult::Value(written as u64)));
            }
            Some(Ok(MsgSendResult::Value(
                state.foundation.stream_write_bytes(id, &bytes).unwrap_or(-1) as u64,
            )))
        }
        "getBuffer:length:" => Some(Ok(match state.foundation.stream_buffer_bytes(id) {
            Some(bytes) => {
                if ints[0] != 0 {
                    let addr = core.data_slot(&bytes);
                    core.write_u64(ints[0], addr);
                }
                if ints[1] != 0 {
                    core.write_u64(ints[1], bytes.len() as u64);
                }
                MsgSendResult::Value(1)
            }
            None => MsgSendResult::Value(0),
        })),
        _ => None,
    }
}

// --- Formatter object-value out-parameters ---

fn formatter_object_value(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    id: ObjectId,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let text = state
        .foundation_id_of(core, ints[1])
        .and_then(|t| state.foundation.string_value(t))
        .unwrap_or_default();
    let parsed: Option<ObjectId> = if class == "NSNumberFormatter" {
        state.foundation.parse_number_for_formatter(id, &text).map(|v| {
            let decimal = state.foundation.send_message(
                "NSNumberFormatter",
                "generatesDecimalNumbers",
                id,
                &[],
            );
            if matches!(decimal, Ok(FoundationValue::Bool(true))) {
                let text_id = state.foundation.nsstring(&text);
                match state.foundation.send_class_message(
                    "NSDecimalNumber",
                    "decimalNumberWithString:",
                    &[FoundationValue::Object(text_id)],
                ) {
                    Ok(FoundationValue::Object(decimal_id)) => decimal_id,
                    _ => state.foundation.nsnumber_double(v),
                }
            } else {
                state.foundation.nsnumber_double(v)
            }
        })
    } else {
        state
            .foundation
            .parse_date_for_formatter(id, &text)
            .map(|seconds| state.foundation.make_date_reference(seconds))
    };
    Ok(match parsed {
        Some(object) => {
            if ints[0] != 0 {
                let addr = state.addr_of(core, object);
                core.write_u64(ints[0], addr);
            }
            if ints[2] != 0 {
                core.write_u64(ints[2], 0);
                core.write_u64(ints[2] + 8, text.encode_utf16().count() as u64);
            }
            if ints[3] != 0 {
                core.write_u64(ints[3], 0);
            }
            MsgSendResult::Value(1)
        }
        None => {
            if ints[0] != 0 {
                core.write_u64(ints[0], 0);
            }
            if ints[3] != 0 {
                let error = state.foundation.make_error(
                    "NSCocoaErrorDomain",
                    2048,
                    Some("The value is invalid.".to_string()),
                );
                let addr = state.addr_of(core, error);
                core.write_u64(ints[3], addr);
            }
            MsgSendResult::Value(0)
        }
    })
}

// --- Fast enumeration ---

fn fast_enumeration(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
    id: ObjectId,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let state_ptr = ints[0];
    let buffer = ints[1];
    let capacity = ints[2].min(4096) as usize;
    let items: Vec<ObjectId> = match class {
        "NSArray" | "NSMutableArray" => state.foundation.bridge_array_items(id),
        "NSSet" | "NSMutableSet" | "NSCountedSet" => state.foundation.bridge_set_items(id),
        "NSDictionary" | "NSMutableDictionary" => state.foundation.bridge_dict_keys(id),
        "NSOrderedSet" | "NSMutableOrderedSet" => {
            state.foundation.bridge_ordered_set_items(id)
        }
        "NSHashTable" => state.foundation.bridge_hash_table_items(id),
        "NSMapTable" => state.foundation.bridge_map_table_keys(id),
        "NSEnumerator" | "NSDirectoryEnumerator" => {
            if !state.enum_items.contains_key(&id) {
                let drained = state.foundation.bridge_enumerator_remaining(id);
                state.enum_items.insert(id, drained);
            }
            state.enum_items.get(&id).cloned().unwrap_or_default()
        }
        _ => Vec::new(),
    };
    let index = core.read_u64(state_ptr).unwrap_or(0) as usize;
    if index >= items.len() {
        return Ok(MsgSendResult::Value(0));
    }
    let count = capacity.min(items.len() - index);
    let mut bytes = Vec::new();
    for item in &items[index..index + count] {
        let addr = state.addr_of(core, *item);
        bytes.extend_from_slice(&addr.to_le_bytes());
    }
    let _ = core.write_bytes(buffer, &bytes);
    core.write_u64(state_ptr, (index + count) as u64);
    core.write_u64(state_ptr + 8, buffer);
    let slot = match state.mutation_slots.get(&id) {
        Some(slot) => *slot,
        None => {
            let slot = core.data_slot(&[0u8; 8]);
            state.mutation_slots.insert(id, slot);
            slot
        }
    };
    core.write_u64(slot, state.foundation.mutation_counter(id));
    core.write_u64(state_ptr + 16, slot);
    Ok(MsgSendResult::Value(count as u64))
}


/// Interceptions that call guest code (blocks, guest KVC,
/// delegate callbacks). Run with the state borrow released.
fn foundation_guest_interception(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    match selector {
        "readDataOfMinLength:maxLength:timeout:completionHandler:" => {
            return Some(stream_task_read(cell, core, call));
        }
        "writeData:timeout:completionHandler:" => {
            return Some(stream_task_write(cell, core, call));
        }
        "sendMessage:completionHandler:" => return Some(ws_send(cell, core, call)),
        "receiveMessageWithCompletionHandler:" => return Some(ws_receive(cell, core, call)),
        "cancelWithCloseCode:reason:" => {
            // Close the socket, then let Foundation record the
            // close code and state.
            let task_id = cell.borrow_mut().foundation_id_of(core, call.object_addr);
            if let Some(task_id) = task_id {
                let mut state = cell.borrow_mut();
                if let Some(ws) = state.ws_tasks.get_mut(&task_id) {
                    let _ = ws.close();
                }
            }
            return None;
        }
        "archivedDataWithRootObject:"
        | "archivedDataWithRootObject:requiringSecureCoding:error:"
        | "archiveRootObject:toFile:" => {
            let root = {
                let mut state = cell.borrow_mut();
                state.foundation_id_or_external(core, call.args.ints[0])
            };
            if let Some(root) = root {
                harvest_encodes(cell, core, root);
            }
            let mut state = cell.borrow_mut();
            return Some(foundation_state_dispatch(&mut state, core, class, call));
        }
        "finishEncoding" | "encodedData" => {
            let root = {
                let mut state = cell.borrow_mut();
                state
                    .foundation_id_of(core, call.object_addr)
                    .and_then(|id| state.foundation.archiver_root(id))
            };
            if let Some(root) = root {
                harvest_encodes(cell, core, root);
            }
            let mut state = cell.borrow_mut();
            return Some(foundation_state_dispatch(&mut state, core, class, call));
        }
        "invoke" | "invokeWithTarget:" if class == "NSInvocation" => {
            if let Some(result) = invocation_guest_invoke(cell, core, call) {
                return Some(result);
            }
            return None;
        }
        "evaluateWithObject:" | "evaluateWithObject:substitutionVariables:" => {
            let block = {
                let mut state = cell.borrow_mut();
                state
                    .foundation_id_of(core, call.object_addr)
                    .and_then(|id| state.foundation.predicate_block(id))
            };
            if let Some(block) = block {
                let bindings = if selector == "evaluateWithObject:substitutionVariables:" {
                    call.args.ints[1]
                } else {
                    0
                };
                let result = core
                    .call_guest_block(block, &[call.args.ints[0], bindings], &[])
                    .unwrap_or(0);
                return Some(Ok(MsgSendResult::Value(u64::from(result != 0))));
            }
            return None;
        }
        "expressionValueWithObject:context:" => {
            let block = {
                let mut state = cell.borrow_mut();
                state
                    .foundation_id_of(core, call.object_addr)
                    .and_then(|id| state.foundation.expression_block(id))
            };
            if let Some((block, arguments)) = block {
                let arguments_addr = {
                    let mut state = cell.borrow_mut();
                    let array = state.foundation.nsarray(&arguments);
                    state.addr_of(core, array)
                };
                let result = core
                    .call_guest_block(
                        block,
                        &[call.args.ints[0], arguments_addr, call.args.ints[1]],
                        &[],
                    )
                    .unwrap_or(0);
                if result == 0 {
                    return Some(Ok(MsgSendResult::Value(0)));
                }
                let mut state = cell.borrow_mut();
                return Some(Ok(match state.foundation_id_or_external(core, result) {
                    Some(id) => state.object_result(core, id),
                    None => MsgSendResult::Value(0),
                }));
            }
            return None;
        }
        "differenceByTransformingChangesWithBlock:" => {
            return Some(difference_transform(cell, core, call));
        }
        "enumerateDatesStartingAfterDate:matchingComponents:options:usingBlock:"
            if class == "NSCalendar" =>
        {
            return Some(enumerate_dates(cell, core, call));
        }
        "valueForKey:" | "valueForKeyPath:" | "setValue:forKey:" | "setValue:forKeyPath:"
            if !call.is_class_method =>
        {
            let is_foundation = cell
                .borrow_mut()
                .foundation_id_of(core, call.object_addr)
                .is_some();
            if !is_foundation {
                return Some(kvc_guest(cell, core, call));
            }
            return None;
        }
        _ => {}
    }
    block_enumeration(cell, core, class, call)
}

fn addr_of_id(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, id: ObjectId) -> u64 {
    cell.borrow_mut().addr_of(core, id)
}

fn guest_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    selector: &str,
    int_args: &[u64],
) -> Result<MsgSendResult, BridgeError> {
    let class = core
        .lookup_object(addr)
        .map(|(class, _)| class)
        .or_else(|| match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => Some(class),
            _ => None,
        })
        .unwrap_or_else(|| "NSObject".to_string());
    let mut ints = [0u64; 6];
    for (i, arg) in int_args.iter().take(6).enumerate() {
        ints[i] = *arg;
    }
    let inner = MsgCall {
        class,
        is_class_method: false,
        object: None,
        object_addr: addr,
        selector: selector.to_string(),
        args: objc_runtime::bridge::MsgSendArgs {
            ints,
            floats: [0; 8],
            stack: [0; 8],
        },
        super_class: None,
        stret_dest: 0,
    };
    dispatch_call(cell, core, &inner)
}


/// A BOOL* stop flag for enumeration blocks.
struct StopFlag {
    ptr: u64,
}

impl StopFlag {
    fn new(core: &mut BridgeCore) -> Self {
        Self {
            ptr: core.data_slot(&[0]),
        }
    }

    fn reset(&self, core: &mut BridgeCore) {
        let _ = core.write_bytes(self.ptr, &[0]);
    }

    fn stopped(&self, core: &mut BridgeCore) -> bool {
        core.read_bytes(self.ptr, 1)
            .map(|b| b.first().copied().unwrap_or(0) != 0)
            .unwrap_or(false)
    }
}

fn collection_items(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Option<Vec<u64>> {
    let mut state = cell.borrow_mut();
    let id = state.foundation_id_of(core, call.object_addr)?;
    let items = match class {
        "NSArray" | "NSMutableArray" => state.foundation.bridge_array_items(id),
        "NSSet" | "NSMutableSet" | "NSCountedSet" => state.foundation.bridge_set_items(id),
        "NSOrderedSet" | "NSMutableOrderedSet" => {
            state.foundation.bridge_ordered_set_items(id)
        }
        "NSHashTable" => state.foundation.bridge_hash_table_items(id),
        _ => return None,
    };
    Some(items.iter().map(|item| state.addr_of(core, *item)).collect())
}

fn block_enumeration(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    let stop = StopFlag::new(core);
    match selector {
        "enumerateObjectsAtIndexes:options:usingBlock:" => {
            let indexes = {
                let mut state = cell.borrow_mut();
                let set_id = state.foundation_id_of(core, ints[0])?;
                state.foundation.index_set_indexes(set_id, None)
            };
            let options = ints[1];
            let block = ints[2];
            let items = collection_items(cell, core, class, call)?;
            let mut order: Vec<u64> = indexes
                .into_iter()
                .filter(|index| (*index as usize) < items.len())
                .collect();
            if options & 2 != 0 {
                order.reverse();
            }
            for index in order {
                stop.reset(core);
                let _ = core.call_guest_block(
                    block,
                    &[items[index as usize], index, stop.ptr],
                    &[],
                );
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "indexOfObject:inSortedRange:options:usingComparator:" => {
            let target = ints[0];
            let (loc, len) = (ints[1] as usize, ints[2] as usize);
            let options = ints[3];
            let block = ints[4];
            let items = collection_items(cell, core, class, call)?;
            let start = loc.min(items.len());
            let end = (start + len).min(items.len());
            let compare = |core: &mut BridgeCore, item: u64| -> i64 {
                core.call_guest_block(block, &[item, target], &[])
                    .unwrap_or(0) as i64
            };
            // Lower bound: first index whose element is >= target.
            let mut lo = start;
            let mut hi = end;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if compare(core, items[mid]) < 0 {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let lower = lo;
            // Upper bound: first index whose element is > target.
            let mut lo = lower;
            let mut hi = end;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if compare(core, items[mid]) <= 0 {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let upper = lo;
            let found = lower < end && compare(core, items[lower]) == 0;
            let result = if options & 1024 != 0 {
                Some(lower as u64)
            } else if !found {
                None
            } else if options & 512 != 0 {
                Some((upper - 1) as u64)
            } else {
                Some(lower as u64)
            };
            Some(Ok(MsgSendResult::Value(result.unwrap_or(u64::MAX))))
        }
        "keysOfEntriesPassingTest:" | "keysOfEntriesWithOptions:passingTest:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let pairs = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                let keys = state.foundation.bridge_dict_keys(id);
                let mut pairs = Vec::new();
                for key in keys {
                    let value = state.foundation.send_message(
                        class,
                        "objectForKey:",
                        id,
                        &[FoundationValue::Object(key)],
                    );
                    let key_addr = state.addr_of(core, key);
                    let value_addr = match value {
                        Ok(FoundationValue::Object(value_id)) => state.addr_of(core, value_id),
                        _ => 0,
                    };
                    pairs.push((key, key_addr, value_addr));
                }
                pairs
            };
            let mut order: Vec<usize> = (0..pairs.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            let mut kept: Vec<ObjectId> = Vec::new();
            for index in order {
                stop.reset(core);
                let (key, key_addr, value_addr) = pairs[index];
                let passed = core
                    .call_guest_block(block, &[key_addr, value_addr, stop.ptr], &[])
                    .unwrap_or(0)
                    != 0;
                if passed {
                    kept.push(key);
                }
                if stop.stopped(core) {
                    break;
                }
            }
            let mut state = cell.borrow_mut();
            let array = state.foundation.alloc_array(kept);
            let set = state
                .foundation
                .send_class_message("NSSet", "setWithArray:", &[FoundationValue::Object(array)]);
            Some(Ok(match set {
                Ok(FoundationValue::Object(set_id)) => state.object_result(core, set_id),
                _ => state.object_result(core, array),
            }))
        }
        "objectsPassingTest:" | "objectsWithOptions:passingTest:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let items = collection_items(cell, core, class, call)?;
            let mut order: Vec<usize> = (0..items.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            let mut kept_addrs: Vec<u64> = Vec::new();
            for index in order {
                stop.reset(core);
                let passed = core
                    .call_guest_block(block, &[items[index], stop.ptr], &[])
                    .unwrap_or(0)
                    != 0;
                if passed {
                    kept_addrs.push(items[index]);
                }
                if stop.stopped(core) {
                    break;
                }
            }
            let mut state = cell.borrow_mut();
            let kept: Vec<ObjectId> = kept_addrs
                .iter()
                .filter_map(|addr| state.foundation_id_or_external(core, *addr))
                .collect();
            let array = state.foundation.alloc_array(kept);
            let set = state
                .foundation
                .send_class_message("NSSet", "setWithArray:", &[FoundationValue::Object(array)]);
            Some(Ok(match set {
                Ok(FoundationValue::Object(set_id)) => state.object_result(core, set_id),
                _ => state.object_result(core, array),
            }))
        }
        "sortRange:options:usingComparator:" => {
            let (loc, len) = (ints[0] as usize, ints[1] as usize);
            let block = ints[3];
            let mut items = collection_items(cell, core, class, call)?;
            let start = loc.min(items.len());
            let end = (start + len).min(items.len());
            for i in (start + 1)..end {
                let mut j = i;
                while j > start {
                    let order = core
                        .call_guest_block(block, &[items[j - 1], items[j]], &[])
                        .unwrap_or(0) as i64;
                    if order > 0 {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            let mut state = cell.borrow_mut();
            let id = state.foundation_id_of(core, call.object_addr)?;
            let ids: Vec<ObjectId> = items
                .iter()
                .filter_map(|addr| state.foundation_id_or_external(core, *addr))
                .collect();
            state.foundation.bridge_set_ordered_items(id, ids);
            Some(Ok(MsgSendResult::Void))
        }
        "enumerateIndexesWithOptions:usingBlock:"
        | "enumerateRangesUsingBlock:"
        | "enumerateRangesWithOptions:usingBlock:"
        | "indexPassingTest:"
        | "indexesPassingTest:"
        | "indexWithOptions:passingTest:"
        | "indexesWithOptions:passingTest:"
        | "indexInRange:options:passingTest:"
        | "indexesInRange:options:passingTest:" => {
            let in_range = selector.contains("InRange:");
            let with_options = selector.contains("WithOptions:");
            let ranges_form = selector.contains("Ranges");
            let (range, options, block) = if in_range {
                (Some((ints[0], ints[1])), ints[2], ints[3])
            } else if with_options || selector == "enumerateIndexesWithOptions:usingBlock:" {
                (None, ints[0], ints[1])
            } else {
                (None, 0, ints[0])
            };
            let (indexes, ranges) = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                (
                    state.foundation.index_set_indexes(id, range),
                    state.foundation.index_set_ranges(id),
                )
            };
            let reverse = options & 2 != 0;
            if ranges_form {
                let mut order: Vec<(u64, u64)> = ranges;
                if reverse {
                    order.reverse();
                }
                for (loc, len) in order {
                    stop.reset(core);
                    let _ = core.call_guest_block(block, &[loc, len, stop.ptr], &[]);
                    if stop.stopped(core) {
                        break;
                    }
                }
                return Some(Ok(MsgSendResult::Void));
            }
            let mut order = indexes;
            if reverse {
                order.reverse();
            }
            if selector.starts_with("enumerate") {
                for index in order {
                    stop.reset(core);
                    let _ = core.call_guest_block(block, &[index, stop.ptr], &[]);
                    if stop.stopped(core) {
                        break;
                    }
                }
                return Some(Ok(MsgSendResult::Void));
            }
            let collect_all = selector.starts_with("indexes");
            let mut kept: Vec<u64> = Vec::new();
            let mut first: Option<u64> = None;
            for index in order {
                stop.reset(core);
                let passed = core
                    .call_guest_block(block, &[index, stop.ptr], &[])
                    .unwrap_or(0)
                    != 0;
                if passed {
                    if collect_all {
                        kept.push(index);
                    } else {
                        first = Some(index);
                        break;
                    }
                }
                if stop.stopped(core) {
                    break;
                }
            }
            if collect_all {
                let mut state = cell.borrow_mut();
                let set_id = state.foundation.make_index_set(&kept);
                return Some(Ok(state.object_result(core, set_id)));
            }
            Some(Ok(MsgSendResult::Value(first.unwrap_or(u64::MAX))))
        }
        "enumerateObjectsUsingBlock:" | "enumerateObjectsWithOptions:usingBlock:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let items = collection_items(cell, core, class, call)?;
            let indexed = matches!(
                class,
                "NSArray" | "NSMutableArray" | "NSOrderedSet" | "NSMutableOrderedSet"
            );
            let mut order: Vec<usize> = (0..items.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            for index in order {
                stop.reset(core);
                if indexed {
                    let _ = core.call_guest_block(
                        block,
                        &[items[index], index as u64, stop.ptr],
                        &[],
                    );
                } else {
                    let _ = core.call_guest_block(block, &[items[index], stop.ptr], &[]);
                }
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "enumerateKeysAndObjectsUsingBlock:" | "enumerateKeysAndObjectsWithOptions:usingBlock:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let pairs = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                let keys = state.foundation.bridge_dict_keys(id);
                let mut pairs = Vec::new();
                for key in keys {
                    let value = state.foundation.send_message(
                        class,
                        "objectForKey:",
                        id,
                        &[FoundationValue::Object(key)],
                    );
                    let key_addr = state.addr_of(core, key);
                    let value_addr = match value {
                        Ok(FoundationValue::Object(value_id)) => state.addr_of(core, value_id),
                        _ => 0,
                    };
                    pairs.push((key_addr, value_addr));
                }
                pairs
            };
            let mut order: Vec<usize> = (0..pairs.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            for index in order {
                stop.reset(core);
                let (key, value) = pairs[index];
                let _ = core.call_guest_block(block, &[key, value, stop.ptr], &[]);
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "indexOfObjectPassingTest:" | "indexOfObjectWithOptions:passingTest:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let items = collection_items(cell, core, class, call)?;
            let mut order: Vec<usize> = (0..items.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            let mut found = u64::MAX;
            for index in order {
                stop.reset(core);
                let hit = core
                    .call_guest_block(block, &[items[index], index as u64, stop.ptr], &[])
                    .unwrap_or(0);
                if hit != 0 {
                    found = index as u64;
                    break;
                }
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Value(found)))
        }
        "indexesOfObjectsPassingTest:" | "indexesOfObjectsWithOptions:passingTest:" => {
            let with_options = selector.contains("WithOptions:");
            let (options, block) = if with_options {
                (ints[0], ints[1])
            } else {
                (0, ints[0])
            };
            let items = collection_items(cell, core, class, call)?;
            let mut order: Vec<usize> = (0..items.len()).collect();
            if options & 2 != 0 {
                order.reverse();
            }
            let mut indexes = Vec::new();
            for index in order {
                stop.reset(core);
                let hit = core
                    .call_guest_block(block, &[items[index], index as u64, stop.ptr], &[])
                    .unwrap_or(0);
                if hit != 0 {
                    indexes.push(index as u64);
                }
                if stop.stopped(core) {
                    break;
                }
            }
            indexes.sort_unstable();
            let mut state = cell.borrow_mut();
            let id = state.foundation.make_index_set(&indexes);
            Some(Ok(state.object_result(core, id)))
        }
        "sortedArrayUsingComparator:"
        | "sortedArrayWithOptions:usingComparator:"
        | "sortUsingComparator:"
        | "sortWithOptions:usingComparator:"
        | "sortedArrayUsingFunction:context:"
        | "sortedArrayUsingFunction:context:hint:"
        | "sortUsingFunction:context:" => {
            let mut items = collection_items(cell, core, class, call)?;
            let in_place = selector.starts_with("sort");
            let function_form = selector.contains("UsingFunction:");
            let comparator_block = if function_form {
                0
            } else if selector.contains("WithOptions:") {
                ints[1]
            } else {
                ints[0]
            };
            let mut compare = |a: u64, b: u64| -> std::cmp::Ordering {
                let result = if function_form {
                    core.call_guest_fn(ints[0], &[a, b, ints[1]], &[])
                        .unwrap_or(0) as i64
                } else {
                    core.call_guest_block(comparator_block, &[a, b], &[])
                        .unwrap_or(0) as i64
                };
                result.cmp(&0)
            };
            // Stable insertion sort: comparator calls must not
            // run inside sort_by with a borrowed core.
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let ordering = compare(items[j - 1], items[j]);
                    if ordering == std::cmp::Ordering::Greater {
                        items.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            let mut state = cell.borrow_mut();
            let mut ids = Vec::new();
            for addr in &items {
                if let Some(id) = state.foundation_id_or_external(core, *addr) {
                    ids.push(id);
                }
            }
            if in_place {
                if let Some(id) = state.foundation_id_of(core, call.object_addr) {
                    state.foundation.bridge_set_array_items(id, ids);
                }
                Some(Ok(MsgSendResult::Void))
            } else {
                let id = state.foundation.nsarray(&ids);
                Some(Ok(state.object_result(core, id)))
            }
        }
        "keysSortedByValueUsingComparator:" | "keysSortedByValueWithOptions:usingComparator:" => {
            let block = if selector.contains("WithOptions:") {
                ints[1]
            } else {
                ints[0]
            };
            let mut pairs = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                let keys = state.foundation.bridge_dict_keys(id);
                let mut pairs = Vec::new();
                for key in keys {
                    let value = state.foundation.send_message(
                        class,
                        "objectForKey:",
                        id,
                        &[FoundationValue::Object(key)],
                    );
                    let key_addr = state.addr_of(core, key);
                    let value_addr = match value {
                        Ok(FoundationValue::Object(value_id)) => state.addr_of(core, value_id),
                        _ => 0,
                    };
                    pairs.push((key_addr, value_addr));
                }
                pairs
            };
            for i in 1..pairs.len() {
                let mut j = i;
                while j > 0 {
                    let result = core
                        .call_guest_block(block, &[pairs[j - 1].1, pairs[j].1], &[])
                        .unwrap_or(0) as i64;
                    if result > 0 {
                        pairs.swap(j - 1, j);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            let mut state = cell.borrow_mut();
            let mut ids = Vec::new();
            for (key, _) in &pairs {
                if let Some(id) = state.foundation_id_or_external(core, *key) {
                    ids.push(id);
                }
            }
            let id = state.foundation.nsarray(&ids);
            Some(Ok(state.object_result(core, id)))
        }
        "enumerateIndexesUsingBlock:" | "enumerateIndexesInRange:options:usingBlock:" => {
            let (range, block) = if selector.contains("InRange:") {
                (Some((ints[0], ints[1])), ints[3])
            } else {
                (None, ints[0])
            };
            let indexes = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                state.foundation.index_set_indexes(id, range)
            };
            for index in indexes {
                stop.reset(core);
                let _ = core.call_guest_block(block, &[index, stop.ptr], &[]);
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "enumerateLinesUsingBlock:" => {
            let text = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                state.foundation.string_value(id)?
            };
            let mut lines: Vec<&str> = text.split('\n').collect();
            if text.ends_with('\n') {
                lines.pop();
            }
            for line in lines {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let line_addr = {
                    let mut state = cell.borrow_mut();
                    let id = state.foundation.nsstring(line);
                    state.addr_of(core, id)
                };
                stop.reset(core);
                let _ = core.call_guest_block(ints[0], &[line_addr, stop.ptr], &[]);
                if stop.stopped(core) {
                    break;
                }
            }
            Some(Ok(MsgSendResult::Void))
        }
        "enumerateSubstringsInRange:options:usingBlock:" => {
            Some(enumerate_substrings(cell, core, call))
        }
        "enumerateAttributesInRange:options:usingBlock:"
        | "enumerateAttribute:inRange:options:usingBlock:" => {
            Some(enumerate_attributes(cell, core, class, call))
        }
        "enumerateByteRangesUsingBlock:" => {
            let bytes = {
                let mut state = cell.borrow_mut();
                let id = state.foundation_id_of(core, call.object_addr)?;
                state.foundation.data_value(id)?
            };
            let ptr = core.data_slot(&bytes);
            stop.reset(core);
            let _ = core.call_guest_block(
                ints[0],
                &[ptr, 0, bytes.len() as u64, stop.ptr],
                &[],
            );
            Some(Ok(MsgSendResult::Void))
        }
        "enumerateTagsInRange:scheme:options:usingBlock:" if class == "NSLinguisticTagger" => {
            Some(enumerate_tags(cell, core, call))
        }
        "enumerateMatchesInString:options:range:usingBlock:"
            if class == "NSRegularExpression" =>
        {
            Some(enumerate_matches(cell, core, call))
        }
        _ => None,
    }
}

fn enumerate_substrings(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let text = {
        let mut state = cell.borrow_mut();
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        state
            .foundation
            .string_value(id)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let range_start = (ints[0] as usize).min(units.len());
    let range_len = (ints[1] as usize).min(units.len() - range_start);
    let options = ints[2];
    let block = ints[3];
    let kind = options & 0xFF;
    let substring_required = options & 512 == 0;
    // Segments: (location, length, enclosing location, enclosing length).
    let mut segments: Vec<(usize, usize, usize, usize)> = Vec::new();
    let slice = &units[range_start..range_start + range_len];
    match kind {
        1 => {
            // Paragraphs: groups of lines separated by blank lines.
            let mut start = 0usize;
            let mut i = 0usize;
            while i < slice.len() {
                if slice[i] == 0x0A {
                    // Blank line (or end) closes the paragraph.
                    let next = i + 1;
                    if next >= slice.len() || slice[next] == 0x0A {
                        let mut end = next;
                        while end < slice.len() && slice[end] == 0x0A {
                            end += 1;
                        }
                        segments.push((start, i - start, start, end - start));
                        start = end;
                        i = end;
                        continue;
                    }
                }
                i += 1;
            }
            if start < slice.len() {
                segments.push((start, slice.len() - start, start, slice.len() - start));
            }
        }
        2 => {
            // Composed character sequences: base + combining marks.
            let mut i = 0usize;
            while i < slice.len() {
                let start = i;
                i += 1;
                while i < slice.len() && is_combining_mark(slice[i]) {
                    i += 1;
                }
                segments.push((start, i - start, start, i - start));
            }
        }
        3 => {
            // Words: alphanumeric runs; enclosing extends to the
            // next word.
            let mut i = 0usize;
            while i < slice.len() {
                if is_word_unit(slice[i]) {
                    let start = i;
                    while i < slice.len() && is_word_unit(slice[i]) {
                        i += 1;
                    }
                    let word_end = i;
                    while i < slice.len() && !is_word_unit(slice[i]) {
                        i += 1;
                    }
                    segments.push((start, word_end - start, start, i - start));
                } else {
                    i += 1;
                }
            }
        }
        4 => {
            // Sentences: terminator plus following spaces.
            let mut start = 0usize;
            let mut i = 0usize;
            while i < slice.len() {
                if matches!(slice[i], 0x2E | 0x21 | 0x3F) {
                    let mut end = i + 1;
                    while end < slice.len() && slice[end] == 0x20 {
                        end += 1;
                    }
                    segments.push((start, i + 1 - start, start, end - start));
                    start = end;
                    i = end;
                    continue;
                }
                i += 1;
            }
            if start < slice.len() {
                segments.push((start, slice.len() - start, start, slice.len() - start));
            }
        }
        _ => {
            // Lines (default).
            let mut start = 0usize;
            let mut i = 0usize;
            while i < slice.len() {
                if slice[i] == 0x0A {
                    segments.push((start, i - start, start, i + 1 - start));
                    start = i + 1;
                }
                i += 1;
            }
            if start < slice.len() {
                segments.push((start, slice.len() - start, start, slice.len() - start));
            }
        }
    }
    if options & 256 != 0 {
        segments.reverse();
    }
    let stop = StopFlag::new(core);
    for (location, length, enclosing_location, enclosing_length) in segments {
        let substring_addr = if substring_required {
            let substring =
                String::from_utf16_lossy(&slice[location..location + length]);
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsstring(&substring);
            state.addr_of(core, id)
        } else {
            0
        };
        stop.reset(core);
        let _ = core.call_guest_block(
            block,
            &[
                substring_addr,
                (range_start + location) as u64,
                length as u64,
                (range_start + enclosing_location) as u64,
                enclosing_length as u64,
                stop.ptr,
            ],
            &[],
        );
        if stop.stopped(core) {
            break;
        }
    }
    Ok(MsgSendResult::Void)
}

fn is_combining_mark(unit: u16) -> bool {
    matches!(unit, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
}

fn is_word_unit(unit: u16) -> bool {
    char::from_u32(unit as u32)
        .map(|c| c.is_alphanumeric() || c == '_')
        .unwrap_or(false)
}

fn enumerate_attributes(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    _class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let by_name = call.selector.starts_with("enumerateAttribute:");
    let (range, options, block) = if by_name {
        ((ints[1], ints[2]), ints[3], ints[4])
    } else {
        ((ints[0], ints[1]), ints[2], ints[3])
    };
    let runs = {
        let mut state = cell.borrow_mut();
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let mut runs: Vec<(u64, u64, u64)> = Vec::new();
        let mut cursor = range.0;
        let limit = (range.0, range.1);
        let attribute_name = if by_name {
            state.foundation_id_of(core, ints[0])
        } else {
            None
        };
        while cursor < range.0 + range.1 {
            let Some((dict, location, length)) =
                state.foundation.attributed_run_at(id, cursor, limit)
            else {
                break;
            };
            let value_addr = if by_name {
                match attribute_name {
                    Some(name) => {
                        let value = state.foundation.send_message(
                            "NSDictionary",
                            "objectForKey:",
                            dict,
                            &[FoundationValue::Object(name)],
                        );
                        match value {
                            Ok(FoundationValue::Object(value_id)) => {
                                state.addr_of(core, value_id)
                            }
                            _ => 0,
                        }
                    }
                    None => 0,
                }
            } else {
                state.addr_of(core, dict)
            };
            runs.push((value_addr, location, length));
            cursor = location + length;
        }
        runs
    };
    let mut runs = runs;
    if options & 2 != 0 {
        runs.reverse();
    }
    let stop = StopFlag::new(core);
    for (value_addr, location, length) in runs {
        stop.reset(core);
        let _ = core.call_guest_block(block, &[value_addr, location, length, stop.ptr], &[]);
        if stop.stopped(core) {
            break;
        }
    }
    Ok(MsgSendResult::Void)
}

fn enumerate_tags(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let (tags, text) = {
        let mut state = cell.borrow_mut();
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let scheme = state
            .foundation_id_of(core, ints[2])
            .and_then(|s| state.foundation.string_value(s))
            .unwrap_or_default();
        let tags = state
            .foundation
            .tagger_tags_in_range(id, (ints[0], ints[1]), &scheme);
        let text = state
            .foundation
            .send_message("NSLinguisticTagger", "string", id, &[])
            .ok()
            .and_then(|v| match v {
                FoundationValue::Object(text_id) => state.foundation.string_value(text_id),
                _ => None,
            })
            .unwrap_or_default();
        (tags, text)
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let stop = StopFlag::new(core);
    for (tag, (location, length)) in tags {
        // Sentence range: expand to sentence terminators.
        let mut start = location as usize;
        while start > 0 && !matches!(units[start - 1], 0x2E | 0x21 | 0x3F | 0x0A) {
            start -= 1;
        }
        let mut end = (location + length) as usize;
        while end < units.len() && !matches!(units[end], 0x2E | 0x21 | 0x3F | 0x0A) {
            end += 1;
        }
        if end < units.len() {
            end += 1;
        }
        let tag_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsstring(&tag);
            state.addr_of(core, id)
        };
        stop.reset(core);
        let _ = core.call_guest_block(
            ints[3],
            &[
                tag_addr,
                location,
                length,
                start as u64,
                (end - start) as u64,
                stop.ptr,
            ],
            &[],
        );
        if stop.stopped(core) {
            break;
        }
    }
    Ok(MsgSendResult::Void)
}

fn enumerate_matches(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let options = ints[1];
    let results = {
        let mut state = cell.borrow_mut();
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let string = state
            .foundation_id_of(core, ints[0])
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let matches = state.foundation.send_message(
            "NSRegularExpression",
            "matchesInString:options:range:",
            id,
            &[
                FoundationValue::Object(string),
                FoundationValue::Int((options & !3) as i64),
                FoundationValue::Range {
                    location: ints[2],
                    length: ints[3],
                },
            ],
        );
        match matches {
            Ok(FoundationValue::Object(array_id)) => state
                .foundation
                .bridge_array_items(array_id)
                .iter()
                .map(|item| state.addr_of(core, *item))
                .collect::<Vec<u64>>(),
            _ => Vec::new(),
        }
    };
    let stop = StopFlag::new(core);
    for result in results {
        stop.reset(core);
        let _ = core.call_guest_block(ints[4], &[result, 0, stop.ptr], &[]);
        if stop.stopped(core) {
            return Ok(MsgSendResult::Void);
        }
    }
    if options & 2 != 0 {
        // NSMatchingReportCompletion: a final nil-result call.
        stop.reset(core);
        let _ = core.call_guest_block(ints[4], &[0, 2, stop.ptr], &[]);
    }
    Ok(MsgSendResult::Void)
}

fn enumerate_dates(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let (calendar_id, components_id, start) = {
        let mut state = cell.borrow_mut();
        let calendar_id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let components_id = state
            .foundation_id_of(core, ints[1])
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let start = state
            .foundation_id_of(core, ints[0])
            .and_then(|d| state.foundation.date_value(d).ok())
            .unwrap_or(0.0);
        (calendar_id, components_id, start)
    };
    let stop = StopFlag::new(core);
    let mut cursor = start;
    for _ in 0..100_000 {
        let next = {
            let mut state = cell.borrow_mut();
            state
                .foundation
                .calendar_next_date_matching(calendar_id, cursor, components_id)
        };
        let Some(next) = next else { break };
        if next <= cursor {
            break;
        }
        let date_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.make_date_reference(next);
            state.addr_of(core, id)
        };
        stop.reset(core);
        let _ = core.call_guest_block(ints[3], &[date_addr, 1, stop.ptr], &[]);
        cursor = next;
        if stop.stopped(core) {
            break;
        }
    }
    Ok(MsgSendResult::Void)
}

fn difference_transform(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let changes = {
        let mut state = cell.borrow_mut();
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
        let mut changes = state.foundation.diff_removals(id);
        changes.extend(state.foundation.diff_insertions(id));
        changes
            .iter()
            .map(|change| state.addr_of(core, *change))
            .collect::<Vec<u64>>()
    };
    let mut insertions = Vec::new();
    let mut removals = Vec::new();
    for change_addr in changes {
        let new_addr = core
            .call_guest_block(call.args.ints[0], &[change_addr], &[])
            .unwrap_or(0);
        if new_addr == 0 {
            continue;
        }
        let mut state = cell.borrow_mut();
        let Some(new_id) = state.foundation_id_or_external(core, new_addr) else {
            continue;
        };
        let change_type = state.foundation.send_message(
            "NSOrderedCollectionChange",
            "changeType",
            new_id,
            &[],
        );
        if matches!(change_type, Ok(FoundationValue::Int(1))) {
            insertions.push(new_id);
        } else {
            removals.push(new_id);
        }
    }
    let mut state = cell.borrow_mut();
    let id = state.foundation.make_difference(insertions, removals);
    Ok(state.object_result(core, id))
}

// --- Guest-receiver KVC ---

fn kvc_guest(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let key_of = |state: &mut HleState, core: &mut BridgeCore, addr: u64| -> String {
        state
            .foundation_id_of(core, addr)
            .and_then(|id| state.foundation.string_value(id))
            .unwrap_or_default()
    };
    match call.selector.as_str() {
        "valueForKey:" => {
            let key = {
                let mut state = cell.borrow_mut();
                key_of(&mut state, core, ints[0])
            };
            kvc_value_for_key(cell, core, call.object_addr, &key)
        }
        "valueForKeyPath:" => {
            let path = {
                let mut state = cell.borrow_mut();
                key_of(&mut state, core, ints[0])
            };
            kvc_value_for_key_path(cell, core, call.object_addr, &path)
        }
        "setValue:forKey:" => {
            let key = {
                let mut state = cell.borrow_mut();
                key_of(&mut state, core, ints[1])
            };
            kvc_set_value_for_key(cell, core, call.object_addr, ints[0], &key)?;
            Ok(MsgSendResult::Void)
        }
        "setValue:forKeyPath:" => {
            let path = {
                let mut state = cell.borrow_mut();
                key_of(&mut state, core, ints[1])
            };
            let components: Vec<&str> = path.split('.').collect();
            let (last, parents) = components
                .split_last()
                .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
            let mut current = call.object_addr;
            for component in parents {
                let result = kvc_value_for_key(cell, core, current, component)?;
                current = result_addr(core, &result);
                if current == 0 {
                    return Ok(MsgSendResult::Void);
                }
            }
            kvc_set_value_for_key(cell, core, current, ints[0], last)?;
            Ok(MsgSendResult::Void)
        }
        _ => Err(unknown_selector(&call.class, &call.selector)),
    }
}

fn capitalized(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn kvc_value_for_key(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    key: &str,
) -> Result<MsgSendResult, BridgeError> {
    if addr == 0 {
        return Ok(MsgSendResult::Value(0));
    }
    // Foundation receivers use Foundation KVC.
    {
        let mut state = cell.borrow_mut();
        if let Some(id) = state.foundation_id_of(core, addr) {
            let key_id = state.foundation.nsstring(key);
            let result = state.foundation.send_message(
                "NSObject",
                "valueForKey:",
                id,
                &[FoundationValue::Object(key_id)],
            );
            return match result {
                Ok(value) => Ok(foundation_result(&mut state, core, value, None, &dummy_call(addr))),
                Err(e) => Err(BridgeError::Dispatch(format!("valueForKey: {e}"))),
            };
        }
    }
    // Guest accessors: <key>, get<Key>, is<Key>.
    let capital = capitalized(key);
    for candidate in [key.to_string(), format!("get{capital}"), format!("is{capital}")] {
        if let Ok(result) = guest_call(cell, core, addr, &candidate, &[]) {
            return Ok(result);
        }
    }
    // Foundation KVC over the external stand-in raises the
    // unknown-key error.
    let mut state = cell.borrow_mut();
    let id = state
        .foundation_id_or_external(core, addr)
        .ok_or_else(|| unknown_selector("NSObject", "valueForKey:"))?;
    let key_id = state.foundation.nsstring(key);
    let result = state.foundation.send_message(
        "NSObject",
        "valueForKey:",
        id,
        &[FoundationValue::Object(key_id)],
    );
    match result {
        Ok(value) => Ok(foundation_result(&mut state, core, value, None, &dummy_call(addr))),
        Err(e) => Err(BridgeError::Dispatch(format!("valueForKey: {e}"))),
    }
}

fn dummy_call(addr: u64) -> MsgCall {
    MsgCall {
        class: "NSObject".to_string(),
        is_class_method: false,
        object: None,
        object_addr: addr,
        selector: String::new(),
        args: objc_runtime::bridge::MsgSendArgs {
            ints: [0; 6],
            floats: [0; 8],
            stack: [0; 8],
        },
        super_class: None,
        stret_dest: 0,
    }
}

fn kvc_value_for_key_path(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    path: &str,
) -> Result<MsgSendResult, BridgeError> {
    let components: Vec<&str> = path.split('.').collect();
    let mut current = addr;
    for (index, component) in components.iter().enumerate() {
        let last = index + 1 == components.len();
        if component.starts_with('@') {
            // Collection operators run in Foundation KVC.
            let remaining = components[index..].join(".");
            let mut state = cell.borrow_mut();
            let id = state
                .foundation_id_or_external(core, current)
                .ok_or_else(|| unknown_selector("NSObject", "valueForKeyPath:"))?;
            let path_id = state.foundation.nsstring(&remaining);
            let result = state.foundation.send_message(
                "NSObject",
                "valueForKeyPath:",
                id,
                &[FoundationValue::Object(path_id)],
            );
            return match result {
                Ok(value) => {
                    Ok(foundation_result(&mut state, core, value, None, &dummy_call(current)))
                }
                Err(e) => Err(BridgeError::Dispatch(format!("valueForKeyPath: {e}"))),
            };
        }
        let result = kvc_value_for_key(cell, core, current, component)?;
        if last {
            return Ok(result);
        }
        current = result_addr(core, &result);
        if current == 0 {
            return Ok(MsgSendResult::Value(0));
        }
        // Scalar results box into NSNumber for the next step.
        let resolvable = core.lookup_object(current).is_some()
            || matches!(
                core.resolve_receiver(current),
                Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { .. })
            );
        if !resolvable {
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsnumber_int(current as i64);
            current = state.addr_of(core, id);
        }
    }
    Ok(MsgSendResult::Value(current))
}

fn kvc_set_value_for_key(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    value_addr: u64,
    key: &str,
) -> Result<(), BridgeError> {
    {
        let mut state = cell.borrow_mut();
        if let Some(id) = state.foundation_id_of(core, addr) {
            let value = state.foundation_id_or_external(core, value_addr);
            let key_id = state.foundation.nsstring(key);
            let value_arg = match value {
                Some(value) => FoundationValue::Object(value),
                None => FoundationValue::Null,
            };
            let result = state.foundation.send_message(
                "NSObject",
                "setValue:forKey:",
                id,
                &[value_arg, FoundationValue::Object(key_id)],
            );
            return match result {
                Ok(_) => Ok(()),
                Err(e) => Err(BridgeError::Dispatch(format!("setValue:forKey: {e}"))),
            };
        }
    }
    let setter = format!("set{}:", capitalized(key));
    if guest_call(cell, core, addr, &setter, &[value_addr]).is_ok() {
        return Ok(());
    }
    let mut state = cell.borrow_mut();
    let id = state
        .foundation_id_or_external(core, addr)
        .ok_or_else(|| unknown_selector("NSObject", "setValue:forKey:"))?;
    let value = state.foundation_id_or_external(core, value_addr);
    let key_id = state.foundation.nsstring(key);
    let value_arg = match value {
        Some(value) => FoundationValue::Object(value),
        None => FoundationValue::Null,
    };
    let result = state.foundation.send_message(
        "NSObject",
        "setValue:forKey:",
        id,
        &[value_arg, FoundationValue::Object(key_id)],
    );
    match result {
        Ok(_) => Ok(()),
        Err(e) => Err(BridgeError::Dispatch(format!("setValue:forKey: {e}"))),
    }
}

// --- Invocation guest invoke ---

fn invocation_guest_invoke(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let invocation_id = cell.borrow_mut().foundation_id_of(core, call.object_addr)?;
    if call.selector == "invokeWithTarget:" {
        let mut state = cell.borrow_mut();
        let target = state.foundation_id_or_external(core, call.args.ints[0]);
        if let Some(target) = target {
            let _ = state.foundation.send_message(
                "NSInvocation",
                "setTarget:",
                invocation_id,
                &[FoundationValue::Object(target)],
            );
        }
    }
    let (target_addr, selector, signature) = {
        let mut state = cell.borrow_mut();
        let target = state.foundation.invocation_target(invocation_id)?;
        let target_addr = state.foundation.external_addr(target)?;
        if target_addr == 0 {
            return None;
        }
        let selector = match state
            .foundation
            .send_message("NSInvocation", "selector", invocation_id, &[])
        {
            Ok(FoundationValue::String(name)) => name,
            _ => return None,
        };
        let signature = match state
            .foundation
            .send_message("NSInvocation", "methodSignature", invocation_id, &[])
        {
            Ok(FoundationValue::Object(signature_id)) => {
                match state.foundation.send_message(
                    "NSMethodSignature",
                    "numberOfArguments",
                    signature_id,
                    &[],
                ) {
                    Ok(FoundationValue::Int(count)) => count as usize,
                    _ => 2,
                }
            }
            _ => 2,
        };
        (target_addr, selector, signature)
    };
    // Decode arguments from the invocation byte store.
    let mut int_args: Vec<u64> = Vec::new();
    let mut float_args: Vec<f64> = Vec::new();
    for index in 2..signature {
        let (enc, bytes) = {
            let state = cell.borrow_mut();
            let enc = state.foundation.invocation_argument_type(invocation_id, index)?;
            let bytes = state.foundation.invocation_argument(invocation_id, index);
            (enc, bytes)
        };
        decode_invocation_bytes(core, &enc, &bytes, &mut int_args, &mut float_args);
    }
    let return_enc = {
        let state = cell.borrow_mut();
        state
            .foundation
            .invocation_return_type(invocation_id)
            .unwrap_or_else(|| "v".to_string())
    };
    let stret_dest = if type_size(&return_enc) > 16 {
        core.data_slot(&vec![0u8; type_size(&return_enc)])
    } else {
        0
    };
    let mut ints = [0u64; 6];
    let mut stack = [0u64; 8];
    for (i, arg) in int_args.iter().enumerate() {
        if i < 6 {
            ints[i] = *arg;
        } else if i - 6 < 8 {
            stack[i - 6] = *arg;
        }
    }
    let mut floats = [0u128; 8];
    for (i, arg) in float_args.iter().take(8).enumerate() {
        floats[i] = arg.to_bits() as u128;
    }
    let class = core
        .lookup_object(target_addr)
        .map(|(class, _)| class)
        .unwrap_or_else(|| "NSObject".to_string());
    let inner = MsgCall {
        class,
        is_class_method: false,
        object: None,
        object_addr: target_addr,
        selector: selector.clone(),
        args: objc_runtime::bridge::MsgSendArgs {
            ints,
            floats,
            stack,
        },
        super_class: None,
        stret_dest,
    };
    let result = match dispatch_call(cell, core, &inner) {
        Ok(result) => result,
        Err(error) => return Some(Err(error)),
    };
    let return_bytes = encode_result_bytes(core, &result, &return_enc, stret_dest);
    let mut state = cell.borrow_mut();
    state
        .foundation
        .invocation_set_return_value(invocation_id, return_bytes);
    Some(Ok(MsgSendResult::Void))
}

fn decode_invocation_bytes(
    core: &mut BridgeCore,
    enc: &str,
    bytes: &[u8],
    int_args: &mut Vec<u64>,
    float_args: &mut Vec<f64>,
) {
    let read_u64 = |offset: usize| -> u64 {
        let mut buffer = [0u8; 8];
        let available = bytes.len().saturating_sub(offset).min(8);
        buffer[..available].copy_from_slice(&bytes[offset..offset + available]);
        u64::from_le_bytes(buffer)
    };
    match enc.chars().next() {
        Some('d') => float_args.push(f64::from_bits(read_u64(0))),
        Some('f') => float_args.push(f32::from_bits(read_u64(0) as u32) as f64),
        Some('{') => {
            if let Some((is_double, count)) = hfa_info(enc) {
                for i in 0..count {
                    if is_double {
                        float_args.push(f64::from_bits(read_u64(i * 8)));
                    } else {
                        float_args.push(f32::from_bits(read_u64(i * 4) as u32) as f64);
                    }
                }
            } else if type_size(enc) <= 16 {
                int_args.push(read_u64(0));
                if type_size(enc) > 8 {
                    int_args.push(read_u64(8));
                }
            } else {
                int_args.push(core.data_slot(bytes));
            }
        }
        _ => int_args.push(read_u64(0)),
    }
}

fn encode_result_bytes(
    core: &mut BridgeCore,
    result: &MsgSendResult,
    return_enc: &str,
    stret_dest: u64,
) -> Vec<u8> {
    let size = type_size(return_enc);
    let mut bytes = vec![0u8; size.max(8)];
    match result {
        MsgSendResult::Value(v) => bytes[..8].copy_from_slice(&v.to_le_bytes()),
        MsgSendResult::Double(d) => {
            if return_enc == "f" {
                bytes[..4].copy_from_slice(&(*d as f32).to_le_bytes());
            } else {
                bytes[..8].copy_from_slice(&d.to_le_bytes());
            }
        }
        MsgSendResult::Float(f) => {
            bytes[..4].copy_from_slice(&f.to_le_bytes());
        }
        MsgSendResult::Object { .. } => {
            let addr = result_addr(core, result);
            bytes[..8].copy_from_slice(&addr.to_le_bytes());
        }
        MsgSendResult::Pair(x0, x1) => {
            bytes[..8].copy_from_slice(&x0.to_le_bytes());
            if bytes.len() >= 16 {
                bytes[8..16].copy_from_slice(&x1.to_le_bytes());
            }
        }
        MsgSendResult::Point(x, y) | MsgSendResult::Size(x, y) => {
            bytes[..8].copy_from_slice(&x.to_le_bytes());
            bytes[8..16].copy_from_slice(&y.to_le_bytes());
        }
        MsgSendResult::Rect(x, y, w, h) => {
            for (i, v) in [x, y, w, h].iter().enumerate() {
                bytes[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        MsgSendResult::AffineTransform(a, b, c, d, tx, ty) => {
            for (i, v) in [a, b, c, d, tx, ty].iter().enumerate() {
                bytes[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
            }
        }
        MsgSendResult::StructWritten => {
            if stret_dest != 0 {
                bytes = core.read_bytes(stret_dest, size).unwrap_or(bytes);
            }
        }
        MsgSendResult::Void => {}
    }
    bytes.truncate(size.max(1));
    bytes
}

// --- Stream task and WebSocket completions ---

fn url_error_id(state: &mut HleState, code: i64, description: &str) -> ObjectId {
    state
        .foundation
        .make_error("NSURLErrorDomain", code, Some(description.to_string()))
}

fn stream_task_read(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let min_length = ints[0] as usize;
    let max_length = ints[1] as usize;
    let timeout = call.args.double(0);
    let block = ints[2];
    let task_id = cell
        .borrow_mut()
        .foundation_id_of(core, call.object_addr)
        .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
    let outcome = {
        let mut state = cell.borrow_mut();
        match state.tcp_streams.get_mut(&task_id) {
            Some(stream) => {
                use std::io::Read;
                let _ = stream.set_read_timeout(if timeout > 0.0 {
                    Some(std::time::Duration::from_secs_f64(timeout))
                } else {
                    None
                });
                let cap = if max_length == 0 {
                    1 << 24
                } else {
                    max_length
                };
                let mut buffer: Vec<u8> = Vec::new();
                let mut at_eof = false;
                let mut error: Option<i64> = None;
                loop {
                    let mut chunk = vec![0u8; 65536.min(cap.saturating_sub(buffer.len()).max(1))];
                    match stream.read(&mut chunk) {
                        Ok(0) => {
                            at_eof = true;
                            break;
                        }
                        Ok(read) => {
                            buffer.extend_from_slice(&chunk[..read]);
                            if buffer.len() >= min_length.max(1) || buffer.len() >= cap {
                                break;
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            if buffer.is_empty() {
                                error = Some(-1001);
                            }
                            break;
                        }
                        Err(_) => {
                            if buffer.is_empty() {
                                error = Some(-1005);
                            }
                            break;
                        }
                    }
                }
                (buffer, at_eof, error)
            }
            None => (Vec::new(), false, Some(-1005)),
        }
    };
    let (data, at_eof, error) = outcome;
    let (data_addr, error_addr) = {
        let mut state = cell.borrow_mut();
        let data_addr = match error {
            Some(_) => 0,
            None => {
                let id = state.foundation.make_data(data);
                state.addr_of(core, id)
            }
        };
        let error_addr = match error {
            Some(code) => {
                let id = url_error_id(&mut state, code, "The network connection was lost.");
                state.addr_of(core, id)
            }
            None => 0,
        };
        (data_addr, error_addr)
    };
    let _ = core.call_guest_block(block, &[data_addr, u64::from(at_eof), error_addr], &[]);
    Ok(MsgSendResult::Void)
}

fn stream_task_write(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let timeout = call.args.double(0);
    let block = ints[1];
    let task_id = cell
        .borrow_mut()
        .foundation_id_of(core, call.object_addr)
        .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
    let error = {
        let mut state = cell.borrow_mut();
        let bytes = state
            .foundation_id_of(core, ints[0])
            .and_then(|id| state.foundation.data_value(id))
            .unwrap_or_default();
        match state.tcp_streams.get_mut(&task_id) {
            Some(stream) => {
                use std::io::Write;
                let _ = stream.set_write_timeout(if timeout > 0.0 {
                    Some(std::time::Duration::from_secs_f64(timeout))
                } else {
                    None
                });
                match stream.write_all(&bytes) {
                    Ok(()) => None,
                    Err(_) => Some(-1005),
                }
            }
            None => Some(-1005),
        }
    };
    let error_addr = match error {
        Some(code) => {
            let mut state = cell.borrow_mut();
            let id = url_error_id(&mut state, code, "The network connection was lost.");
            state.addr_of(core, id)
        }
        None => 0,
    };
    let _ = core.call_guest_block(block, &[error_addr], &[]);
    Ok(MsgSendResult::Void)
}

fn ws_send(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let task_id = cell
        .borrow_mut()
        .foundation_id_of(core, call.object_addr)
        .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
    let error = {
        let mut state = cell.borrow_mut();
        let message = state.foundation_id_of(core, ints[0]);
        let (kind, data, text) = match message {
            Some(message) => {
                let kind = match state.foundation.send_message(
                    "NSURLSessionWebSocketMessage",
                    "type",
                    message,
                    &[],
                ) {
                    Ok(FoundationValue::Int(kind)) => kind,
                    _ => 0,
                };
                let data = match state.foundation.send_message(
                    "NSURLSessionWebSocketMessage",
                    "data",
                    message,
                    &[],
                ) {
                    Ok(FoundationValue::Object(data_id)) => {
                        state.foundation.data_value(data_id).unwrap_or_default()
                    }
                    _ => Vec::new(),
                };
                let text = match state.foundation.send_message(
                    "NSURLSessionWebSocketMessage",
                    "string",
                    message,
                    &[],
                ) {
                    Ok(FoundationValue::Object(text_id)) => {
                        state.foundation.string_value(text_id).unwrap_or_default()
                    }
                    _ => String::new(),
                };
                (kind, data, text)
            }
            None => (0, Vec::new(), String::new()),
        };
        match state.ws_tasks.get_mut(&task_id) {
            Some(ws) => {
                let result = if kind == 1 {
                    ws.send_text(&text)
                } else {
                    ws.send_binary(&data)
                };
                result.err().map(|_| -1005)
            }
            None => Some(-1005),
        }
    };
    let error_addr = match error {
        Some(code) => {
            let mut state = cell.borrow_mut();
            let id = url_error_id(&mut state, code, "The network connection was lost.");
            state.addr_of(core, id)
        }
        None => 0,
    };
    let _ = core.call_guest_block(ints[1], &[error_addr], &[]);
    Ok(MsgSendResult::Void)
}

fn ws_receive(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let task_id = cell
        .borrow_mut()
        .foundation_id_of(core, call.object_addr)
        .ok_or_else(|| unknown_selector(&call.class, &call.selector))?;
    let outcome = {
        let mut state = cell.borrow_mut();
        match state.ws_tasks.get_mut(&task_id) {
            Some(ws) => loop {
                match ws.receive() {
                Ok(networking::WebSocketMessage::Ping(_))
                | Ok(networking::WebSocketMessage::Pong(_)) => continue,
                Ok(networking::WebSocketMessage::Text(text)) => {
                    let message = state.foundation.alloc_default("NSURLSessionWebSocketMessage");
                    match message {
                        Some(message) => {
                            let text_id = state.foundation.nsstring(&text);
                            let _ = state.foundation.send_message(
                                "NSURLSessionWebSocketMessage",
                                "initWithString:",
                                message,
                                &[FoundationValue::Object(text_id)],
                            );
                            break (Some(message), None, None);
                        }
                        None => break (None, Some(-1005), None),
                    }
                }
                Ok(networking::WebSocketMessage::Binary(data)) => {
                    let message = state.foundation.alloc_default("NSURLSessionWebSocketMessage");
                    match message {
                        Some(message) => {
                            let data_id = state.foundation.make_data(data);
                            let _ = state.foundation.send_message(
                                "NSURLSessionWebSocketMessage",
                                "initWithData:",
                                message,
                                &[FoundationValue::Object(data_id)],
                            );
                            break (Some(message), None, None);
                        }
                        None => break (None, Some(-1005), None),
                    }
                }
                Ok(networking::WebSocketMessage::Close(_)) => {
                    break (None, Some(-1005), ws.close_code());
                }
                Err(_) => break (None, Some(-1005), ws.close_code()),
                }
            },
            None => (None, Some(-1005), None),
        }
    };
    let (message, error, close_code) = outcome;
    if let Some(code) = close_code {
        // Delegate close notification.
        let delegate = task_delegate(cell, core, task_id, None);
        if delegate != 0 && delegate_responds(core, delegate, "URLSession:webSocketTask:didCloseWithCode:reason:") {
            let session_addr = session_addr_of(cell, core, task_id);
            let _ = delegate_call(
                cell,
                core,
                delegate,
                "URLSession:webSocketTask:didCloseWithCode:reason:",
                &[session_addr, call.object_addr, code as u64, 0],
            );
        }
    }
    let (message_addr, error_addr) = {
        let mut state = cell.borrow_mut();
        let message_addr = message.map(|id| state.addr_of(core, id)).unwrap_or(0);
        let error_addr = match error {
            Some(code) => {
                let id = url_error_id(&mut state, code, "The network connection was lost.");
                state.addr_of(core, id)
            }
            None => 0,
        };
        (message_addr, error_addr)
    };
    let _ = core.call_guest_block(call.args.ints[0], &[message_addr, error_addr], &[]);
    Ok(MsgSendResult::Void)
}

/// Run guest encodeWithCoder: for every guest object in the
/// archive graph that has not been harvested yet, recording
/// the encoded fields for the archiver.
fn harvest_encodes(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, root: ObjectId) {
    for _ in 0..10_000 {
        let candidates = {
            let mut state = cell.borrow_mut();
            state.foundation.encode_candidates(root)
        };
        if candidates.is_empty() {
            break;
        }
        for candidate in candidates {
            let addr = {
                let state = cell.borrow_mut();
                state.foundation.external_addr(candidate)
            };
            let Some(addr) = addr.filter(|addr| *addr != 0) else {
                // Mark harvested with no fields so the loop ends.
                cell.borrow_mut()
                    .foundation
                    .set_archived_fields(candidate, Vec::new());
                continue;
            };
            let coder_addr = {
                let mut state = cell.borrow_mut();
                let coder = state.foundation.make_encode_coder();
                state.addr_of(core, coder)
            };
            let _ = guest_call(cell, core, addr, "encodeWithCoder:", &[coder_addr]);
            let mut state = cell.borrow_mut();
            let coder_id = state.foundation_id_of(core, coder_addr);
            let fields = match coder_id {
                Some(coder_id) => state.foundation.coder_harvest(coder_id),
                None => Vec::new(),
            };
            state.foundation.set_archived_fields(candidate, fields);
        }
    }
}

// --- Pending-delivery drain ---

struct DrainBatch {
    unarchives: Vec<(ObjectId, Vec<(String, foundation::wave1::ArchivedField)>)>,
    kvo: Vec<foundation::wave1::PendingKvo>,
    performs: Vec<foundation::wave1::PendingPerform>,
    notifications: Vec<foundation::wave1::PendingNotification>,
    timers: Vec<foundation::wave1::PendingTimer>,
    xml_events: Vec<foundation::wave1::PendingXmlEvent>,
    blocks: Vec<foundation::wave1::PendingBlock>,
}

impl DrainBatch {
    fn is_empty(&self) -> bool {
        self.unarchives.is_empty()
            && self.kvo.is_empty()
            && self.performs.is_empty()
            && self.notifications.is_empty()
            && self.timers.is_empty()
            && self.xml_events.is_empty()
            && self.blocks.is_empty()
    }
}

/// Deliver queued Foundation work to guest code: unarchived
/// objects, KVO, performs, notifications, timers, XML parser
/// events, and completion blocks.
fn drain_foundation_pending(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore) {
    for _ in 0..100_000 {
        let batch = {
            let mut state = cell.borrow_mut();
            DrainBatch {
                unarchives: state.foundation.take_pending_unarchives(),
                kvo: state.foundation.take_pending_kvo(),
                performs: state.foundation.take_pending_performs(),
                notifications: state.foundation.take_pending_notifications(),
                timers: state.foundation.take_pending_timers(),
                xml_events: state.foundation.take_pending_xml_events(),
                blocks: state.foundation.take_pending_blocks(),
            }
        };
        if batch.is_empty() {
            break;
        }
        for (placeholder, fields) in batch.unarchives {
            deliver_unarchive(cell, core, placeholder, fields);
        }
        for item in batch.kvo {
            deliver_kvo(cell, core, item);
        }
        for item in batch.performs {
            deliver_perform(cell, core, item);
        }
        for item in batch.notifications {
            deliver_notification(cell, core, item);
        }
        for item in batch.timers {
            deliver_timer(cell, core, item);
        }
        for item in batch.xml_events {
            deliver_xml_event(cell, core, item);
        }
        for item in batch.blocks {
            deliver_block(cell, core, item);
        }
    }
}

fn deliver_unarchive(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    placeholder: ObjectId,
    fields: Vec<(String, foundation::wave1::ArchivedField)>,
) {
    let class = {
        let state = cell.borrow_mut();
        match state.foundation.object_class_name(placeholder) {
            Ok(class) => class,
            Err(_) => return,
        }
    };
    if !core.is_guest_class(&class) {
        return;
    }
    let Ok(addr) = core.alloc_guest_object(&class) else {
        return;
    };
    let coder_addr = {
        let mut state = cell.borrow_mut();
        let guest_id = state.foundation.external_object(addr, &class);
        state.foundation.set_archived_fields(guest_id, fields.clone());
        let unarchiver = state.foundation.unarchiver_with_fields(fields, guest_id);
        state.addr_of(core, unarchiver)
    };
    let final_addr = match guest_call(cell, core, addr, "initWithCoder:", &[coder_addr]) {
        Ok(result) => {
            let result = result_addr(core, &result);
            if result == 0 {
                addr
            } else {
                result
            }
        }
        Err(_) => addr,
    };
    cell.borrow_mut().unarchived_guest.insert(placeholder, final_addr);
}

fn deliver_kvo(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingKvo,
) {
    let observer_addr = {
        let state = cell.borrow_mut();
        state.foundation.external_addr(item.observer)
    };
    match observer_addr {
        Some(addr) if addr != 0 => {
            let key_addr = {
                let mut state = cell.borrow_mut();
                let id = state.foundation.nsstring(&item.key_path);
                state.addr_of(core, id)
            };
            let object_addr = addr_of_id(cell, core, item.object);
            let change_addr = item
                .change
                .map(|id| addr_of_id(cell, core, id))
                .unwrap_or(0);
            let _ = guest_call(
                cell,
                core,
                addr,
                "observeValueForKeyPath:ofObject:change:context:",
                &[key_addr, object_addr, change_addr, item.context],
            );
        }
        _ => {
            let mut state = cell.borrow_mut();
            let key_id = state.foundation.nsstring(&item.key_path);
            let class = state
                .foundation
                .object_class_name(item.observer)
                .unwrap_or_else(|_| "NSObject".to_string());
            let _ = state.foundation.send_message(
                &class,
                "observeValueForKeyPath:ofObject:change:context:",
                item.observer,
                &[
                    FoundationValue::Object(key_id),
                    FoundationValue::Object(item.object),
                    match item.change {
                        Some(change) => FoundationValue::Object(change),
                        None => FoundationValue::Null,
                    },
                    FoundationValue::GuestAddr(item.context),
                ],
            );
        }
    }
}

fn deliver_perform(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingPerform,
) {
    let target_addr = {
        let state = cell.borrow_mut();
        state.foundation.external_addr(item.target)
    };
    match target_addr {
        Some(addr) if addr != 0 => {
            let object_addr = item.object.map(|id| addr_of_id(cell, core, id)).unwrap_or(0);
            let args: Vec<u64> = if item.object.is_some() {
                vec![object_addr]
            } else {
                Vec::new()
            };
            let _ = guest_call(cell, core, addr, &item.selector, &args);
        }
        _ => {
            let mut state = cell.borrow_mut();
            let class = state
                .foundation
                .object_class_name(item.target)
                .unwrap_or_else(|_| "NSObject".to_string());
            let args: Vec<FoundationValue> = match item.object {
                Some(object) => vec![FoundationValue::Object(object)],
                None => Vec::new(),
            };
            let _ = state
                .foundation
                .send_message(&class, &item.selector, item.target, &args);
        }
    }
}

fn deliver_notification(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingNotification,
) {
    let notification_addr = addr_of_id(cell, core, item.notification);
    if item.block != 0 {
        let _ = core.call_guest_block(item.block, &[notification_addr], &[]);
        return;
    }
    let Some(selector) = item.selector else {
        return;
    };
    let observer_addr = {
        let state = cell.borrow_mut();
        state.foundation.external_addr(item.observer)
    };
    match observer_addr {
        Some(addr) if addr != 0 => {
            let _ = guest_call(cell, core, addr, &selector, &[notification_addr]);
        }
        _ => {
            let mut state = cell.borrow_mut();
            let class = state
                .foundation
                .object_class_name(item.observer)
                .unwrap_or_else(|_| "NSObject".to_string());
            let _ = state.foundation.send_message(
                &class,
                &selector,
                item.observer,
                &[FoundationValue::Object(item.notification)],
            );
        }
    }
}

fn deliver_timer(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingTimer,
) {
    let timer_addr = addr_of_id(cell, core, item.timer);
    if item.block != 0 {
        let _ = core.call_guest_block(item.block, &[timer_addr], &[]);
        return;
    }
    let (Some(target), Some(selector)) = (item.target, item.selector) else {
        return;
    };
    let target_addr = {
        let state = cell.borrow_mut();
        state.foundation.external_addr(target)
    };
    match target_addr {
        Some(addr) if addr != 0 => {
            let _ = guest_call(cell, core, addr, &selector, &[timer_addr]);
        }
        _ => {
            let mut state = cell.borrow_mut();
            let class = state
                .foundation
                .object_class_name(target)
                .unwrap_or_else(|_| "NSObject".to_string());
            let _ = state.foundation.send_message(
                &class,
                &selector,
                target,
                &[FoundationValue::Object(item.timer)],
            );
        }
    }
}

fn deliver_xml_event(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingXmlEvent,
) {
    use foundation::wave1::XmlEventKind as Kind;
    let parser_addr = addr_of_id(cell, core, item.parser);
    let delegate_addr = {
        let state = cell.borrow_mut();
        state.foundation.external_addr(item.delegate)
    };
    let string_addr = |cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, text: &str| -> u64 {
        let mut state = cell.borrow_mut();
        let id = state.foundation.nsstring(text);
        state.addr_of(core, id)
    };
    match delegate_addr {
        Some(addr) if addr != 0 => {
            match &item.kind {
                Kind::StartDocument => {
                    let _ = guest_call(cell, core, addr, "parserDidStartDocument:", &[parser_addr]);
                }
                Kind::EndDocument => {
                    let _ = guest_call(cell, core, addr, "parserDidEndDocument:", &[parser_addr]);
                }
                Kind::StartElement {
                    name,
                    namespace_uri,
                    qualified_name,
                    attributes,
                } => {
                    let attrs_addr = {
                        let mut state = cell.borrow_mut();
                        let mut pairs = Vec::new();
                        for (key, value) in attributes {
                            let key_id = state.foundation.nsstring(key);
                            let value_id = state.foundation.nsstring(value);
                            pairs.push((key_id, value_id));
                        }
                        let dict = state.foundation.nsdictionary(&pairs).unwrap_or(ObjectId(0));
                        state.addr_of(core, dict)
                    };
                    let name_addr = string_addr(cell, core, name);
                    let ns_addr = string_addr(cell, core, namespace_uri);
                    let qualified_addr = string_addr(cell, core, qualified_name);
                    let _ = guest_call(
                        cell,
                        core,
                        addr,
                        "parser:didStartElement:namespaceURI:qualifiedName:attributes:",
                        &[parser_addr, name_addr, ns_addr, qualified_addr, attrs_addr],
                    );
                }
                Kind::EndElement {
                    name,
                    namespace_uri,
                    qualified_name,
                } => {
                    let name_addr = string_addr(cell, core, name);
                    let ns_addr = string_addr(cell, core, namespace_uri);
                    let qualified_addr = string_addr(cell, core, qualified_name);
                    let _ = guest_call(
                        cell,
                        core,
                        addr,
                        "parser:didEndElement:namespaceURI:qualifiedName:",
                        &[parser_addr, name_addr, ns_addr, qualified_addr],
                    );
                }
                Kind::Characters(text) => {
                    let text_addr = string_addr(cell, core, text);
                    let _ = guest_call(cell, core, addr, "parser:foundCharacters:", &[parser_addr, text_addr]);
                }
                Kind::Comment(text) => {
                    let text_addr = string_addr(cell, core, text);
                    let _ = guest_call(cell, core, addr, "parser:foundComment:", &[parser_addr, text_addr]);
                }
                Kind::CData(bytes) => {
                    let data_addr = {
                        let mut state = cell.borrow_mut();
                        let id = state.foundation.make_data(bytes.clone());
                        state.addr_of(core, id)
                    };
                    let _ = guest_call(cell, core, addr, "parser:foundCDATA:", &[parser_addr, data_addr]);
                }
                Kind::ProcessingInstruction { target, data } => {
                    let target_addr = string_addr(cell, core, target);
                    let data_addr = string_addr(cell, core, data);
                    let _ = guest_call(
                        cell,
                        core,
                        addr,
                        "parser:foundProcessingInstructionWithTarget:data:",
                        &[parser_addr, target_addr, data_addr],
                    );
                }
                Kind::Error { code, description } => {
                    let error_addr = {
                        let mut state = cell.borrow_mut();
                        let id = state.foundation.make_error(
                            "NSXMLParserErrorDomain",
                            *code,
                            Some(description.clone()),
                        );
                        state.addr_of(core, id)
                    };
                    let _ = guest_call(cell, core, addr, "parser:parseErrorOccurred:", &[parser_addr, error_addr]);
                }
            }
        }
        _ => {
            // Foundation delegate: dispatch the matching selector.
            let (selector, args): (&str, Vec<FoundationValue>) = match &item.kind {
                Kind::StartDocument => ("parserDidStartDocument:", vec![FoundationValue::Object(item.parser)]),
                Kind::EndDocument => ("parserDidEndDocument:", vec![FoundationValue::Object(item.parser)]),
                _ => return,
            };
            let mut state = cell.borrow_mut();
            let class = state
                .foundation
                .object_class_name(item.delegate)
                .unwrap_or_else(|_| "NSObject".to_string());
            let _ = state.foundation.send_message(&class, selector, item.delegate, &args);
        }
    }
}

fn deliver_block(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    item: foundation::wave1::PendingBlock,
) {
    let mut int_args: Vec<u64> = Vec::new();
    for object in &item.objects {
        let is_null = {
            let state = cell.borrow_mut();
            matches!(
                state.foundation.object_class_name(*object),
                Ok(class) if class == "NSNull"
            )
        };
        if is_null {
            int_args.push(0);
        } else {
            int_args.push(addr_of_id(cell, core, *object));
        }
    }
    int_args.extend(item.ints.iter().map(|v| *v as u64));
    let _ = core.call_guest_block(item.block, &int_args, &[]);
}

// --- NSURLSession execution ---

fn delegate_responds(core: &mut BridgeCore, addr: u64, selector: &str) -> bool {
    let mut class = core
        .lookup_object(addr)
        .map(|(class, _)| class)
        .or_else(|| match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => Some(class),
            _ => None,
        });
    for _ in 0..64 {
        let Some(name) = class else { return false };
        if core.guest_imp_in_class(&name, selector, false).is_some() {
            return true;
        }
        class = core.superclass_name(&name).map(|s| s.to_string());
    }
    false
}

fn delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    selector: &str,
    args: &[u64],
) -> Option<MsgSendResult> {
    if addr == 0 {
        return None;
    }
    let foundation_delegate = {
        let mut state = cell.borrow_mut();
        state
            .foundation_id_of(core, addr)
            .filter(|id| state.foundation.external_addr(*id).is_none())
    };
    if let Some(id) = foundation_delegate {
        let mut state = cell.borrow_mut();
        let class = state
            .foundation
            .object_class_name(id)
            .unwrap_or_else(|_| "NSObject".to_string());
        let mut foundation_args = Vec::new();
        for arg in args {
            match state.foundation_id_or_external(core, *arg) {
                Some(arg_id) => foundation_args.push(FoundationValue::Object(arg_id)),
                None => foundation_args.push(FoundationValue::Null),
            }
        }
        let result = state.foundation.send_message(&class, selector, id, &foundation_args);
        return match result {
            Ok(value) => Some(foundation_result(&mut state, core, value, None, &dummy_call(addr))),
            Err(_) => None,
        };
    }
    guest_call(cell, core, addr, selector, args).ok()
}

fn task_delegate(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    session: Option<ObjectId>,
) -> u64 {
    let _ = core;
    let state = cell.borrow_mut();
    let task_delegate = state.foundation.task_delegate_addr(task_id);
    if task_delegate != 0 {
        return task_delegate;
    }
    match session {
        Some(session) => state.foundation.session_delegate_addr(session),
        None => 0,
    }
}

fn session_addr_of(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
) -> u64 {
    let session = {
        let state = cell.borrow_mut();
        state.foundation.task_session(task_id)
    };
    match session {
        Some(session) => addr_of_id(cell, core, session),
        None => 0,
    }
}

/// Execute a resumed NSURLSessionTask over the networking
/// crate and deliver delegate callbacks.
fn execute_task(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, call: &MsgCall) {
    let task_addr = call.object_addr;
    let (task_id, info) = {
        let mut state = cell.borrow_mut();
        let Some(task_id) = state.foundation_id_of(core, task_addr) else {
            return;
        };
        let Some(info) = state.foundation.task_request_info(task_id) else {
            return;
        };
        (task_id, info)
    };
    match info.kind {
        3 => {
            match std::net::TcpStream::connect((info.host.as_str(), info.port as u16)) {
                Ok(stream) => {
                    cell.borrow_mut().tcp_streams.insert(task_id, stream);
                }
                Err(_) => {
                    complete_task_with_error(
                        cell,
                        core,
                        task_id,
                        task_addr,
                        &info,
                        -1004,
                        "Could not connect to the server.",
                    );
                }
            }
        }
        4 => match networking::websocket::UrlSessionWebSocketTask::connect(&info.url) {
            Ok(ws) => {
                cell.borrow_mut().ws_tasks.insert(task_id, ws);
                let delegate = task_delegate(cell, core, task_id, info.session);
                if delegate != 0
                    && delegate_responds(
                        core,
                        delegate,
                        "URLSession:webSocketTask:didOpenWithProtocol:",
                    )
                {
                    let session_addr = info
                        .session
                        .map(|s| addr_of_id(cell, core, s))
                        .unwrap_or(0);
                    let _ = delegate_call(
                        cell,
                        core,
                        delegate,
                        "URLSession:webSocketTask:didOpenWithProtocol:",
                        &[session_addr, task_addr, 0],
                    );
                }
            }
            Err(_) => {
                complete_task_with_error(
                    cell,
                    core,
                    task_id,
                    task_addr,
                    &info,
                    -1005,
                    "The network connection was lost.",
                );
            }
        },
        _ => execute_http_task(cell, core, task_id, task_addr, &info),
    }
}

fn complete_task_with_error(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
    code: i64,
    description: &str,
) {
    let error_id = {
        let mut state = cell.borrow_mut();
        let error_id = url_error_id(&mut state, code, description);
        state.foundation.complete_task(task_id, None, None, Some(error_id));
        error_id
    };
    notify_task_complete(cell, core, task_id, task_addr, info, Some(error_id));
}

fn notify_task_complete(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
    error: Option<ObjectId>,
) {
    let delegate = task_delegate(cell, core, task_id, info.session);
    if delegate == 0 {
        return;
    }
    let session_addr = info.session.map(|s| addr_of_id(cell, core, s)).unwrap_or(0);
    let kind = {
        let state = cell.borrow_mut();
        state.foundation.task_kind(task_id)
    };
    if kind == 1
        && error.is_none()
        && delegate_responds(
            core,
            delegate,
            "URLSession:downloadTask:didFinishDownloadingToURL:",
        )
    {
        let url_addr = {
            let mut state = cell.borrow_mut();
            state
                .foundation
                .task_download_url(task_id)
                .map(|id| state.addr_of(core, id))
                .unwrap_or(0)
        };
        let _ = delegate_call(
            cell,
            core,
            delegate,
            "URLSession:downloadTask:didFinishDownloadingToURL:",
            &[session_addr, task_addr, url_addr],
        );
    }
    if delegate_responds(core, delegate, "URLSession:task:didFinishCollectingMetrics:") {
        let metrics_addr = {
            let state = cell.borrow_mut();
            state.foundation.task_metrics(task_id)
        }
        .map(|id| addr_of_id(cell, core, id))
        .unwrap_or(0);
        let _ = delegate_call(
            cell,
            core,
            delegate,
            "URLSession:task:didFinishCollectingMetrics:",
            &[session_addr, task_addr, metrics_addr],
        );
    }
    if delegate_responds(core, delegate, "URLSession:task:didCompleteWithError:") {
        let error_addr = error.map(|id| addr_of_id(cell, core, id)).unwrap_or(0);
        let _ = delegate_call(
            cell,
            core,
            delegate,
            "URLSession:task:didCompleteWithError:",
            &[session_addr, task_addr, error_addr],
        );
    }
}

fn http_method(name: &str) -> networking::HttpMethod {
    match name.to_ascii_uppercase().as_str() {
        "POST" => networking::HttpMethod::Post,
        "PUT" => networking::HttpMethod::Put,
        "DELETE" => networking::HttpMethod::Delete,
        "HEAD" => networking::HttpMethod::Head,
        "PATCH" => networking::HttpMethod::Patch,
        "OPTIONS" => networking::HttpMethod::Options,
        _ => networking::HttpMethod::Get,
    }
}

fn network_error_code(error: &networking::NetworkError) -> (i64, &'static str) {
    use networking::NetworkError as E;
    match error {
        E::InvalidUrl(_) => (-1000, "bad URL"),
        E::Tls(_) => (-1200, "A secure connection could not be established."),
        E::TooManyRedirects(_) => (-1007, "Too many HTTP redirects."),
        E::CacheMiss(_) => (-1008, "The requested resource is not available in the cache."),
        E::UnexpectedStatus(_) => (-1011, "The server returned an invalid response."),
        _ => (-1005, "The network connection was lost."),
    }
}

fn url_to_string(url: &networking::Url) -> String {
    let mut out = format!("{}://{}:{}{}", url.scheme, url.host, url.port, url.path);
    if let Some(query) = &url.query {
        out.push('?');
        out.push_str(query);
    }
    out
}

fn resolve_location(current: &str, location: &str) -> String {
    if location.starts_with("http://") || location.starts_with("https://") {
        return location.to_string();
    }
    let Some(scheme_end) = current.find("://") else {
        return location.to_string();
    };
    let scheme = &current[..scheme_end];
    let rest = &current[scheme_end + 3..];
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if let Some(stripped) = location.strip_prefix("//") {
        return format!("{scheme}://{stripped}");
    }
    if location.starts_with('/') {
        return format!("{scheme}://{authority}{location}");
    }
    let path = &rest[authority_end..];
    let dir_end = path.rfind('/').map(|p| p + 1).unwrap_or(1);
    format!("{scheme}://{authority}{}{location}", &path[..dir_end])
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn execute_http_task(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
) {
    // Cache policy 3 (return cache data, don't load): a miss
    // is an error without a network round trip.
    let cached = cached_response_for_task(cell, core, task_id, info);
    if info.cache_policy == 3 {
        match cached {
            Some((response_id, data)) => {
                deliver_response(cell, core, task_id, task_addr, info, response_id, data);
            }
            None => {
                complete_task_with_error(
                    cell,
                    core,
                    task_id,
                    task_addr,
                    info,
                    -1008,
                    "The requested resource is not available in the cache.",
                );
            }
        }
        return;
    }
    if matches!(info.cache_policy, 0 | 2) {
        if let Some((response_id, data)) = cached {
            deliver_response(cell, core, task_id, task_addr, info, response_id, data);
            return;
        }
    }
    let Ok(mut request) = networking::UrlRequest::get(&info.url) else {
        complete_task_with_error(cell, core, task_id, task_addr, info, -1000, "bad URL");
        return;
    };
    request = request.with_method(http_method(&info.method));
    for (name, value) in &info.headers {
        request = request.with_header(name, value);
    }
    if let Some(body) = &info.body {
        request = request.with_body(body.clone());
    }
    if let Some(cookie) = cookie_header_for_task(cell, core, task_id, info) {
        request = request.with_header("Cookie", &cookie);
    }
    let mut transport = networking::TcpTransport::new();
    if info.timeout > 0.0 {
        transport.timeout = std::time::Duration::from_secs_f64(info.timeout);
    }
    let session = networking::UrlSession::new(std::sync::Arc::new(transport));
    let mut current_url = info.url.clone();
    let mut auth_attempts = 0u32;
    let mut redirects = 0u32;
    loop {
        let response = match session.raw_task(&request) {
            Ok(response) => response,
            Err(error) => {
                let (code, description) = network_error_code(&error);
                complete_task_with_error(cell, core, task_id, task_addr, info, code, description);
                return;
            }
        };
        let status = response.status;
        let location = response.header("Location").map(|s| s.to_string());
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = location {
                redirects += 1;
                if redirects > 20 {
                    complete_task_with_error(
                        cell,
                        core,
                        task_id,
                        task_addr,
                        info,
                        -1007,
                        "Too many HTTP redirects.",
                    );
                    return;
                }
                let next_url = resolve_location(&current_url, &location);
                let mut next_method = request.method;
                let mut next_body = request.body.clone();
                if status == 303 || (matches!(status, 301 | 302) && request.method == networking::HttpMethod::Post)
                {
                    next_method = networking::HttpMethod::Get;
                    next_body = Vec::new();
                }
                let next_request = match redirect_delegate_hook(
                    cell,
                    core,
                    task_id,
                    task_addr,
                    info,
                    &response,
                    &next_url,
                    next_method,
                    &next_body,
                ) {
                    RedirectOutcome::Stop => {
                        let response_id = make_response_id(cell, core, &current_url, &response);
                        deliver_response(
                            cell,
                            core,
                            task_id,
                            task_addr,
                            info,
                            response_id,
                            response.body.clone(),
                        );
                        return;
                    }
                    RedirectOutcome::Proceed(request) => request,
                };
                request = next_request;
                current_url = url_to_string(&request.url);
                continue;
            }
        }
        if status == 401 {
            if let Some(challenge_header) = response.header("WWW-Authenticate") {
                let challenge_header = challenge_header.to_string();
                if auth_attempts == 0 {
                    auth_attempts += 1;
                    match auth_challenge_hook(
                        cell,
                        core,
                        task_id,
                        task_addr,
                        info,
                        &response,
                        &challenge_header,
                        &current_url,
                    ) {
                        AuthOutcome::Retry(authorization) => {
                            request = request.with_header("Authorization", &authorization);
                            continue;
                        }
                        AuthOutcome::Cancel => {
                            complete_task_with_error(
                                cell,
                                core,
                                task_id,
                                task_addr,
                                info,
                                -999,
                                "The operation was cancelled.",
                            );
                            return;
                        }
                        AuthOutcome::Fail(code) => {
                            complete_task_with_error(
                                cell,
                                core,
                                task_id,
                                task_addr,
                                info,
                                code,
                                "Authentication failed.",
                            );
                            return;
                        }
                        AuthOutcome::Deliver => {}
                    }
                }
            }
        }
        let response_id = make_response_id(cell, core, &current_url, &response);
        store_response_cookies_and_cache(cell, core, task_id, info, response_id, &response);
        deliver_response(
            cell,
            core,
            task_id,
            task_addr,
            info,
            response_id,
            response.body.clone(),
        );
        return;
    }
}

fn make_response_id(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    url: &str,
    response: &networking::UrlResponse,
) -> ObjectId {
    let mut state = cell.borrow_mut();
    let _ = core;
    let url_id = state.foundation.nsurl(url);
    state.foundation.make_http_response(
        url_id,
        response.status as i64,
        response.headers.clone(),
        response.body.len() as i64,
    )
}

fn cached_response_for_task(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    info: &foundation::wave1::TaskRequestInfo,
) -> Option<(ObjectId, Vec<u8>)> {
    let mut state = cell.borrow_mut();
    let _ = core;
    let config = info.session.and_then(|s| state.foundation.session_configuration_id(s))?;
    let cache = match state.foundation.send_message(
        "NSURLSessionConfiguration",
        "URLCache",
        config,
        &[],
    ) {
        Ok(FoundationValue::Object(cache)) => cache,
        _ => return None,
    };
    let request = match state.foundation.send_message(
        "NSURLSessionTask",
        "originalRequest",
        task_id,
        &[],
    ) {
        Ok(FoundationValue::Object(request)) => request,
        _ => return None,
    };
    let cached = state.foundation.send_message(
        "NSURLCache",
        "cachedResponseForRequest:",
        cache,
        &[FoundationValue::Object(request)],
    );
    let cached = match cached {
        Ok(FoundationValue::Object(cached)) => cached,
        _ => return None,
    };
    if state.foundation.object_class_name(cached).ok().as_deref() == Some("NSNull") {
        return None;
    }
    let response = match state.foundation.send_message(
        "NSCachedURLResponse",
        "response",
        cached,
        &[],
    ) {
        Ok(FoundationValue::Object(response)) => response,
        _ => return None,
    };
    let data = match state.foundation.send_message("NSCachedURLResponse", "data", cached, &[]) {
        Ok(FoundationValue::Object(data)) => {
            state.foundation.data_value(data).unwrap_or_default()
        }
        _ => Vec::new(),
    };
    Some((response, data))
}

fn cookie_header_for_task(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    info: &foundation::wave1::TaskRequestInfo,
) -> Option<String> {
    let mut state = cell.borrow_mut();
    let _ = core;
    let config = info.session.and_then(|s| state.foundation.session_configuration_id(s))?;
    let should_set = state.foundation.send_message(
        "NSURLSessionConfiguration",
        "HTTPShouldSetCookies",
        config,
        &[],
    );
    if matches!(should_set, Ok(FoundationValue::Bool(false))) {
        return None;
    }
    let storage = match state.foundation.send_message(
        "NSURLSessionConfiguration",
        "HTTPCookieStorage",
        config,
        &[],
    ) {
        Ok(FoundationValue::Object(storage)) => storage,
        _ => return None,
    };
    let request = match state.foundation.send_message(
        "NSURLSessionTask",
        "originalRequest",
        task_id,
        &[],
    ) {
        Ok(FoundationValue::Object(request)) => request,
        _ => return None,
    };
    let url = match state.foundation.send_message("NSURLRequest", "URL", request, &[]) {
        Ok(FoundationValue::Object(url)) => url,
        _ => return None,
    };
    let cookies = match state.foundation.send_message(
        "NSHTTPCookieStorage",
        "cookiesForURL:",
        storage,
        &[FoundationValue::Object(url)],
    ) {
        Ok(FoundationValue::Object(cookies)) => cookies,
        _ => return None,
    };
    let headers = state.foundation.send_class_message(
        "NSHTTPCookie",
        "requestHeaderFieldsWithCookies:",
        &[FoundationValue::Object(cookies)],
    );
    let headers = match headers {
        Ok(FoundationValue::Object(headers)) => headers,
        _ => return None,
    };
    let cookie_key = state.foundation.nsstring("Cookie");
    match state.foundation.send_message(
        "NSDictionary",
        "objectForKey:",
        headers,
        &[FoundationValue::Object(cookie_key)],
    ) {
        Ok(FoundationValue::Object(value)) => state.foundation.string_value(value),
        _ => None,
    }
}

fn store_response_cookies_and_cache(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    info: &foundation::wave1::TaskRequestInfo,
    response_id: ObjectId,
    response: &networking::UrlResponse,
) {
    let mut state = cell.borrow_mut();
    let _ = core;
    let Some(config) = info
        .session
        .and_then(|s| state.foundation.session_configuration_id(s))
    else {
        return;
    };
    let request = match state.foundation.send_message(
        "NSURLSessionTask",
        "originalRequest",
        task_id,
        &[],
    ) {
        Ok(FoundationValue::Object(request)) => request,
        _ => return,
    };
    let url = match state.foundation.send_message("NSURLRequest", "URL", request, &[]) {
        Ok(FoundationValue::Object(url)) => url,
        _ => return,
    };
    // Cookies.
    if let Ok(FoundationValue::Object(storage)) = state.foundation.send_message(
        "NSURLSessionConfiguration",
        "HTTPCookieStorage",
        config,
        &[],
    ) {
        let mut pairs = Vec::new();
        for (name, value) in &response.headers {
            let key_id = state.foundation.nsstring(name);
            let value_id = state.foundation.nsstring(value);
            pairs.push((key_id, value_id));
        }
        if let Ok(headers) = state.foundation.nsdictionary(&pairs) {
            if let Ok(FoundationValue::Object(cookies)) = state.foundation.send_class_message(
                "NSHTTPCookie",
                "cookiesWithResponseHeaderFields:forURL:",
                &[
                    FoundationValue::Object(headers),
                    FoundationValue::Object(url),
                ],
            ) {
                let _ = state.foundation.send_message(
                    "NSHTTPCookieStorage",
                    "setCookies:forURL:mainDocumentURL:",
                    storage,
                    &[
                        FoundationValue::Object(cookies),
                        FoundationValue::Object(url),
                        FoundationValue::Null,
                    ],
                );
            }
        }
    }
    // Cache.
    if let Ok(FoundationValue::Object(cache)) = state.foundation.send_message(
        "NSURLSessionConfiguration",
        "URLCache",
        config,
        &[],
    ) {
        let data_id = state.foundation.make_data(response.body.clone());
        if let Some(cached) = state.foundation.alloc_default("NSCachedURLResponse") {
            let _ = state.foundation.send_message(
                "NSCachedURLResponse",
                "initWithResponse:data:",
                cached,
                &[
                    FoundationValue::Object(response_id),
                    FoundationValue::Object(data_id),
                ],
            );
            let _ = state.foundation.send_message(
                "NSURLCache",
                "storeCachedResponse:forRequest:",
                cache,
                &[
                    FoundationValue::Object(cached),
                    FoundationValue::Object(request),
                ],
            );
        }
    }
}

fn deliver_response(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
    response_id: ObjectId,
    data: Vec<u8>,
) {
    let delegate = task_delegate(cell, core, task_id, info.session);
    let session_addr = info.session.map(|s| addr_of_id(cell, core, s)).unwrap_or(0);
    if delegate != 0
        && delegate_responds(
            core,
            delegate,
            "URLSession:dataTask:didReceiveResponse:completionHandler:",
        )
    {
        let response_addr = addr_of_id(cell, core, response_id);
        let (block, index) = core.make_host_block();
        let _ = delegate_call(
            cell,
            core,
            delegate,
            "URLSession:dataTask:didReceiveResponse:completionHandler:",
            &[session_addr, task_addr, response_addr, block],
        );
        let disposition = core
            .take_host_block_call(index)
            .map(|args| args[0])
            .unwrap_or(0);
        if disposition == 1 {
            complete_task_with_error(
                cell,
                core,
                task_id,
                task_addr,
                info,
                -999,
                "The operation was cancelled.",
            );
            return;
        }
        if disposition == 2 {
            cell.borrow_mut().foundation.convert_task_to_download(task_id);
        }
    }
    let kind = {
        let state = cell.borrow_mut();
        state.foundation.task_kind(task_id)
    };
    if kind == 0
        && delegate != 0
        && delegate_responds(core, delegate, "URLSession:dataTask:didReceiveData:")
    {
        let data_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.make_data(data.clone());
            state.addr_of(core, id)
        };
        let _ = delegate_call(
            cell,
            core,
            delegate,
            "URLSession:dataTask:didReceiveData:",
            &[session_addr, task_addr, data_addr],
        );
    }
    {
        let mut state = cell.borrow_mut();
        state
            .foundation
            .complete_task(task_id, Some(response_id), Some(data), None);
    }
    notify_task_complete(cell, core, task_id, task_addr, info, None);
}

enum RedirectOutcome {
    Stop,
    Proceed(networking::UrlRequest),
}

fn redirect_delegate_hook(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
    response: &networking::UrlResponse,
    next_url: &str,
    next_method: networking::HttpMethod,
    next_body: &[u8],
) -> RedirectOutcome {
    let build = |url: &str, method: networking::HttpMethod, body: &[u8]| -> Option<networking::UrlRequest> {
        let mut request = networking::UrlRequest::get(url).ok()?;
        request = request.with_method(method);
        for (name, value) in &info.headers {
            request = request.with_header(name, value);
        }
        if !body.is_empty() {
            request = request.with_body(body.to_vec());
        }
        Some(request)
    };
    let delegate = task_delegate(cell, core, task_id, info.session);
    if delegate == 0
        || !delegate_responds(
            core,
            delegate,
            "URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:",
        )
    {
        return match build(next_url, next_method, next_body) {
            Some(request) => RedirectOutcome::Proceed(request),
            None => RedirectOutcome::Stop,
        };
    }
    let response_id = make_response_id(cell, core, &info.url, response);
    let response_addr = addr_of_id(cell, core, response_id);
    // Proposed request: a mutable copy of the current request
    // with the new URL and method.
    let proposed_addr = {
        let mut state = cell.borrow_mut();
        let current = state.foundation.send_message(
            "NSURLSessionTask",
            "currentRequest",
            task_id,
            &[],
        );
        let proposed = match current {
            Ok(FoundationValue::Object(current)) => state
                .foundation
                .copy_object(current, true)
                .unwrap_or(current),
            _ => state
                .foundation
                .alloc_default("NSMutableURLRequest")
                .unwrap_or(ObjectId(0)),
        };
        let url_id = state.foundation.nsurl(next_url);
        let _ = state.foundation.send_message(
            "NSMutableURLRequest",
            "setURL:",
            proposed,
            &[FoundationValue::Object(url_id)],
        );
        let method_name = match next_method {
            networking::HttpMethod::Get => "GET",
            networking::HttpMethod::Post => "POST",
            networking::HttpMethod::Put => "PUT",
            networking::HttpMethod::Delete => "DELETE",
            networking::HttpMethod::Head => "HEAD",
            networking::HttpMethod::Patch => "PATCH",
            networking::HttpMethod::Options => "OPTIONS",
        };
        let method_id = state.foundation.nsstring(method_name);
        let _ = state.foundation.send_message(
            "NSMutableURLRequest",
            "setHTTPMethod:",
            proposed,
            &[FoundationValue::Object(method_id)],
        );
        if next_body.is_empty() {
            let _ = state.foundation.send_message(
                "NSMutableURLRequest",
                "setHTTPBody:",
                proposed,
                &[FoundationValue::Null],
            );
        }
        state.addr_of(core, proposed)
    };
    let session_addr = info.session.map(|s| addr_of_id(cell, core, s)).unwrap_or(0);
    let (block, index) = core.make_host_block();
    let _ = delegate_call(
        cell,
        core,
        delegate,
        "URLSession:task:willPerformHTTPRedirection:newRequest:completionHandler:",
        &[session_addr, task_addr, response_addr, proposed_addr, block],
    );
    let chosen = core.take_host_block_call(index).map(|args| args[0]);
    match chosen {
        Some(0) => RedirectOutcome::Stop,
        Some(request_addr) => {
            // Read the chosen request back through Foundation.
            let mut state = cell.borrow_mut();
            let Some(request_id) = state.foundation_id_or_external(core, request_addr) else {
                return RedirectOutcome::Stop;
            };
            let url = state
                .foundation
                .send_message("NSURLRequest", "URL", request_id, &[])
                .ok()
                .and_then(|v| match v {
                    FoundationValue::Object(url_id) => state
                        .foundation
                        .send_message("NSURL", "absoluteString", url_id, &[])
                        .ok()
                        .and_then(|v| match v {
                            FoundationValue::Object(text_id) => {
                                state.foundation.string_value(text_id)
                            }
                            _ => None,
                        }),
                    _ => None,
                })
                .unwrap_or_else(|| next_url.to_string());
            let method = state
                .foundation
                .send_message("NSURLRequest", "HTTPMethod", request_id, &[])
                .ok()
                .and_then(|v| match v {
                    FoundationValue::Object(text_id) => state.foundation.string_value(text_id),
                    _ => None,
                })
                .unwrap_or_else(|| "GET".to_string());
            let body = state
                .foundation
                .send_message("NSURLRequest", "HTTPBody", request_id, &[])
                .ok()
                .and_then(|v| match v {
                    FoundationValue::Object(data_id) => state.foundation.data_value(data_id),
                    _ => None,
                })
                .unwrap_or_default();
            match build(&url, http_method(&method), &body) {
                Some(request) => RedirectOutcome::Proceed(request),
                None => RedirectOutcome::Stop,
            }
        }
        None => match build(next_url, next_method, next_body) {
            Some(request) => RedirectOutcome::Proceed(request),
            None => RedirectOutcome::Stop,
        },
    }
}

enum AuthOutcome {
    Retry(String),
    Cancel,
    Fail(i64),
    Deliver,
}

fn auth_challenge_hook(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    task_id: ObjectId,
    task_addr: u64,
    info: &foundation::wave1::TaskRequestInfo,
    response: &networking::UrlResponse,
    challenge_header: &str,
    current_url: &str,
) -> AuthOutcome {
    let scheme = challenge_header
        .split_whitespace()
        .next()
        .unwrap_or("Basic")
        .to_string();
    let realm = challenge_header
        .split("realm=")
        .nth(1)
        .map(|rest| rest.trim_matches(|c| c == '"' || c == ',').to_string());
    let method = if scheme.eq_ignore_ascii_case("Digest") {
        "NSURLAuthenticationMethodHTTPDigest"
    } else {
        "NSURLAuthenticationMethodHTTPBasic"
    };
    let (host, port, protocol) = parse_url_authority(current_url);
    let delegate = task_delegate(cell, core, task_id, info.session);
    let task_selector = "URLSession:task:didReceiveChallenge:completionHandler:";
    let session_selector = "URLSession:didReceiveChallenge:completionHandler:";
    let has_delegate = delegate != 0
        && (delegate_responds(core, delegate, task_selector)
            || delegate_responds(core, delegate, session_selector));
    if !has_delegate {
        // Stored credential retry, else deliver the 401.
        if scheme.eq_ignore_ascii_case("Basic") {
            if let Some((user, password)) = stored_credential(cell, core, info, &host, port, &protocol, realm.as_deref(), method) {
                return AuthOutcome::Retry(format!(
                    "Basic {}",
                    base64_encode(format!("{user}:{password}").as_bytes())
                ));
            }
        }
        return AuthOutcome::Deliver;
    }
    let response_id = make_response_id(cell, core, current_url, response);
    let challenge_id = {
        let mut state = cell.borrow_mut();
        state.foundation.make_auth_challenge(
            &host,
            port,
            &protocol,
            realm.clone(),
            method,
            Some(response_id),
            0,
        )
    };
    let challenge_addr = addr_of_id(cell, core, challenge_id);
    let session_addr = info.session.map(|s| addr_of_id(cell, core, s)).unwrap_or(0);
    let (block, index) = core.make_host_block();
    if delegate_responds(core, delegate, task_selector) {
        let _ = delegate_call(
            cell,
            core,
            delegate,
            task_selector,
            &[session_addr, task_addr, challenge_addr, block],
        );
    } else {
        let _ = delegate_call(
            cell,
            core,
            delegate,
            session_selector,
            &[session_addr, challenge_addr, block],
        );
    }
    if let Some(args) = core.take_host_block_call(index) {
        let disposition = args[0];
        return match disposition {
            0 => {
                // UseCredential.
                let credential_addr = args[1];
                let credential = {
                    let mut state = cell.borrow_mut();
                    state
                        .foundation_id_or_external(core, credential_addr)
                        .and_then(|id| state.foundation.credential_user_password(id))
                };
                match credential {
                    Some((user, password)) if scheme.eq_ignore_ascii_case("Basic") => {
                        AuthOutcome::Retry(format!(
                            "Basic {}",
                            base64_encode(format!("{user}:{password}").as_bytes())
                        ))
                    }
                    _ => AuthOutcome::Fail(-1012),
                }
            }
            1 => AuthOutcome::Fail(-1012),
            2 => AuthOutcome::Cancel,
            _ => AuthOutcome::Fail(-1012),
        };
    }
    // Sender-based decision (challenge sender methods).
    let (decision, credential) = {
        let state = cell.borrow_mut();
        state.foundation.challenge_decision(challenge_id)
    };
    match decision {
        1 => {
            let credential = credential.and_then(|id| {
                let state = cell.borrow_mut();
                state.foundation.credential_user_password(id)
            });
            match credential {
                Some((user, password)) if scheme.eq_ignore_ascii_case("Basic") => {
                    AuthOutcome::Retry(format!(
                        "Basic {}",
                        base64_encode(format!("{user}:{password}").as_bytes())
                    ))
                }
                _ => AuthOutcome::Fail(-1012),
            }
        }
        2 => AuthOutcome::Deliver,
        3 => AuthOutcome::Cancel,
        _ => AuthOutcome::Fail(-1012),
    }
}

fn stored_credential(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    info: &foundation::wave1::TaskRequestInfo,
    host: &str,
    port: i64,
    protocol: &str,
    realm: Option<&str>,
    method: &str,
) -> Option<(String, String)> {
    let mut state = cell.borrow_mut();
    let _ = core;
    let config = info.session.and_then(|s| state.foundation.session_configuration_id(s))?;
    let storage = match state.foundation.send_message(
        "NSURLSessionConfiguration",
        "URLCredentialStorage",
        config,
        &[],
    ) {
        Ok(FoundationValue::Object(storage)) => storage,
        _ => return None,
    };
    let space = state.foundation.alloc_default("NSURLProtectionSpace")?;
    let host_id = state.foundation.nsstring(host);
    let protocol_id = state.foundation.nsstring(protocol);
    let realm_arg = match realm {
        Some(realm) => FoundationValue::Object(state.foundation.nsstring(realm)),
        None => FoundationValue::Null,
    };
    let method_id = state.foundation.nsstring(method);
    let _ = state.foundation.send_message(
        "NSURLProtectionSpace",
        "initWithHost:port:protocol:realm:authenticationMethod:",
        space,
        &[
            FoundationValue::Object(host_id),
            FoundationValue::Int(port),
            FoundationValue::Object(protocol_id),
            realm_arg,
            FoundationValue::Object(method_id),
        ],
    );
    let credential = state.foundation.send_message(
        "NSURLCredentialStorage",
        "defaultCredentialForProtectionSpace:",
        storage,
        &[FoundationValue::Object(space)],
    );
    match credential {
        Ok(FoundationValue::Object(credential)) => {
            state.foundation.credential_user_password(credential)
        }
        _ => None,
    }
}

fn parse_url_authority(url: &str) -> (String, i64, String) {
    let (protocol, rest) = match url.split_once("://") {
        Some((protocol, rest)) => (protocol.to_string(), rest),
        None => ("http".to_string(), url),
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host.to_string(), port.parse().unwrap_or(0)),
        None => (authority.to_string(), 0),
    };
    let port = if port == 0 {
        if protocol == "https" {
            443
        } else {
            80
        }
    } else {
        port
    };
    (host, port, protocol)
}

fn foundation_post_dispatch(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) {
    if call.selector == "resume" && is_task_class(class) {
        execute_task(cell, core, call);
    }
    drain_foundation_pending(cell, core);
}

fn is_task_class(class: &str) -> bool {
    matches!(
        class,
        "NSURLSessionTask"
            | "NSURLSessionDataTask"
            | "NSURLSessionDownloadTask"
            | "NSURLSessionUploadTask"
            | "NSURLSessionStreamTask"
            | "NSURLSessionWebSocketTask"
    )
}

fn application_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    match call.selector.as_str() {
        "sharedApplication" => {
            if state.app_object_addr != 0 {
                Ok(MsgSendResult::Value(state.app_object_addr))
            } else {
                Ok(MsgSendResult::Object {
                    class: "UIApplication".into(),
                    handle: 1,
                })
            }
        }
        "delegate" => Ok(MsgSendResult::Value(state.app_delegate_addr)),
        "setDelegate:" => {
            state.app_delegate_addr = call.args.ints[0];
            Ok(MsgSendResult::Void)
        }
        "keyWindow" => Ok(MsgSendResult::Value(state.app_window_addr)),
        "windows" => {
            let id = state.foundation.nsarray(&[]);
            Ok(state.object_result(core, id))
        }
        "applicationState" => Ok(MsgSendResult::Value(match state.app.state {
            ApplicationState::Active => 0,
            ApplicationState::Inactive => 1,
            ApplicationState::Background => 2,
        })),
        "openURL:" => {
            if let Some(url) = state.nsstring_value_of(core, call.args.ints[0]) {
                state.app.opened_urls.push(url);
            }
            Ok(MsgSendResult::Value(1))
        }
        _ => Err(unknown_selector(&call.class, &call.selector)),
    }
}

fn responder_dispatch(call: &MsgCall) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    if selector.starts_with("touches")
        || selector.starts_with("motion")
        || selector.starts_with("presses")
        || selector == "remoteControlReceivedWithEvent:"
    {
        return Ok(MsgSendResult::Void);
    }
    match selector {
        "nextResponder" | "canBecomeFirstResponder" | "becomeFirstResponder"
        | "resignFirstResponder" | "isFirstResponder" | "inputView"
        | "inputAccessoryView" | "undoManager" => Ok(MsgSendResult::Value(0)),
        _ => Err(unknown_selector(&call.class, selector)),
    }
}

mod c_fn {
    pub const UI_APPLICATION_MAIN: u32 = 0;
    pub const NS_STRING_FROM_CLASS: u32 = 1;
    pub const NS_CLASS_FROM_STRING: u32 = 2;
    pub const CG_AFFINE_TRANSFORM_MAKE_SCALE: u32 = 3;
    pub const CG_AFFINE_TRANSFORM_MAKE_TRANSLATION: u32 = 4;
    pub const UI_ACCESSIBILITY_IS_REDUCE_MOTION_ENABLED: u32 = 5;
    pub const ARC4RANDOM_UNIFORM: u32 = 6;
    pub const DISPATCH_ASYNC: u32 = 7;
    pub const DISPATCH_SYNC: u32 = 8;
    pub const DISPATCH_ONCE: u32 = 9;
    pub const DISPATCH_AFTER: u32 = 10;
    pub const DISPATCH_TIME: u32 = 11;
    pub const DISPATCH_GET_GLOBAL_QUEUE: u32 = 12;
    pub const DISPATCH_GET_MAIN_QUEUE: u32 = 13;
    pub const DISPATCH_QUEUE_CREATE: u32 = 14;
    pub const DISPATCH_GROUP_CREATE: u32 = 15;
    pub const DISPATCH_GROUP_ENTER: u32 = 16;
    pub const DISPATCH_GROUP_LEAVE: u32 = 17;
    pub const DISPATCH_GROUP_NOTIFY: u32 = 18;
    pub const DISPATCH_MAIN: u32 = 19;
    pub const BLOCK_OBJECT_ASSIGN: u32 = 20;
    pub const BLOCK_OBJECT_DISPOSE: u32 = 21;
    pub const STACK_CHK_FAIL: u32 = 22;
    pub const UNWIND_RESUME: u32 = 23;
    pub const OBJC_PERSONALITY_V0: u32 = 24;
    pub const DYLD_STUB_BINDER: u32 = 25;
    pub const NS_LOG: u32 = 26;
    pub const CG_AFFINE_TRANSFORM_CONCAT: u32 = 27;
    pub const CG_AFFINE_TRANSFORM_EQUAL: u32 = 28;
    pub const CG_AFFINE_TRANSFORM_FROM_STRING: u32 = 29;
    pub const CG_AFFINE_TRANSFORM_INVERT: u32 = 30;
    pub const CG_AFFINE_TRANSFORM_IS_IDENTITY: u32 = 31;
    pub const CG_AFFINE_TRANSFORM_MAKE: u32 = 32;
    pub const CG_AFFINE_TRANSFORM_MAKE_ROTATION: u32 = 33;
    pub const CG_AFFINE_TRANSFORM_ROTATE: u32 = 34;
    pub const CG_AFFINE_TRANSFORM_SCALE: u32 = 35;
    pub const CG_AFFINE_TRANSFORM_TRANSLATE: u32 = 36;
    pub const CG_BITMAP_CONTEXT_CREATE: u32 = 37;
    pub const CG_BITMAP_CONTEXT_CREATE_IMAGE: u32 = 38;
    pub const CG_BITMAP_CONTEXT_GET_ALPHA_INFO: u32 = 39;
    pub const CG_BITMAP_CONTEXT_GET_BITMAP_INFO: u32 = 40;
    pub const CG_BITMAP_CONTEXT_GET_BITS_PER_COMPONENT: u32 = 41;
    pub const CG_BITMAP_CONTEXT_GET_BITS_PER_PIXEL: u32 = 42;
    pub const CG_BITMAP_CONTEXT_GET_BYTES_PER_ROW: u32 = 43;
    pub const CG_BITMAP_CONTEXT_GET_COLOR_SPACE: u32 = 44;
    pub const CG_BITMAP_CONTEXT_GET_DATA: u32 = 45;
    pub const CG_BITMAP_CONTEXT_GET_HEIGHT: u32 = 46;
    pub const CG_BITMAP_CONTEXT_GET_WIDTH: u32 = 47;
    pub const CG_COLOR_CREATE: u32 = 48;
    pub const CG_COLOR_CREATE_COPY: u32 = 49;
    pub const CG_COLOR_CREATE_COPY_WITH_ALPHA: u32 = 50;
    pub const CG_COLOR_CREATE_GENERIC_CMYK: u32 = 51;
    pub const CG_COLOR_CREATE_GENERIC_GRAY: u32 = 52;
    pub const CG_COLOR_CREATE_GENERIC_RGB: u32 = 53;
    pub const CG_COLOR_CREATE_WITH_PATTERN: u32 = 54;
    pub const CG_COLOR_EQUAL_TO_COLOR: u32 = 55;
    pub const CG_COLOR_GET_ALPHA: u32 = 56;
    pub const CG_COLOR_GET_COLOR_SPACE: u32 = 57;
    pub const CG_COLOR_GET_COMPONENTS: u32 = 58;
    pub const CG_COLOR_GET_NUMBER_OF_COMPONENTS: u32 = 59;
    pub const CG_COLOR_SPACE_COPY_NAME: u32 = 60;
    pub const CG_COLOR_SPACE_CREATE_DEVICE_CMYK: u32 = 61;
    pub const CG_COLOR_SPACE_CREATE_DEVICE_GRAY: u32 = 62;
    pub const CG_COLOR_SPACE_CREATE_DEVICE_RGB: u32 = 63;
    pub const CG_COLOR_SPACE_GET_MODEL: u32 = 64;
    pub const CG_COLOR_SPACE_GET_NUMBER_OF_COMPONENTS: u32 = 65;
    pub const CG_CONTEXT_ADD_ARC: u32 = 66;
    pub const CG_CONTEXT_ADD_ARC_TO_POINT: u32 = 67;
    pub const CG_CONTEXT_ADD_CURVE_TO_POINT: u32 = 68;
    pub const CG_CONTEXT_ADD_ELLIPSE: u32 = 69;
    pub const CG_CONTEXT_ADD_LINES: u32 = 70;
    pub const CG_CONTEXT_ADD_LINE_TO_POINT: u32 = 71;
    pub const CG_CONTEXT_ADD_PATH: u32 = 72;
    pub const CG_CONTEXT_ADD_QUAD_CURVE_TO_POINT: u32 = 73;
    pub const CG_CONTEXT_ADD_RECT: u32 = 74;
    pub const CG_CONTEXT_ADD_RECTS: u32 = 75;
    pub const CG_CONTEXT_BEGIN_PATH: u32 = 76;
    pub const CG_CONTEXT_CLEAR_RECT: u32 = 77;
    pub const CG_CONTEXT_CLIP: u32 = 78;
    pub const CG_CONTEXT_CLIP_TO_RECT: u32 = 79;
    pub const CG_CONTEXT_CLIP_TO_RECTS: u32 = 80;
    pub const CG_CONTEXT_CLOSE_PATH: u32 = 81;
    pub const CG_CONTEXT_CONCAT_CTM: u32 = 82;
    pub const CG_CONTEXT_CONVERT_POINT_TO_DEVICE: u32 = 83;
    pub const CG_CONTEXT_CONVERT_POINT_TO_USER: u32 = 84;
    pub const CG_CONTEXT_CONVERT_RECT_TO_DEVICE: u32 = 85;
    pub const CG_CONTEXT_CONVERT_RECT_TO_USER: u32 = 86;
    pub const CG_CONTEXT_CONVERT_SIZE_TO_DEVICE: u32 = 87;
    pub const CG_CONTEXT_CONVERT_SIZE_TO_USER: u32 = 88;
    pub const CG_CONTEXT_COPY_PATH: u32 = 89;
    pub const CG_CONTEXT_DRAW_IMAGE: u32 = 90;
    pub const CG_CONTEXT_DRAW_LINEAR_GRADIENT: u32 = 91;
    pub const CG_CONTEXT_DRAW_PATH: u32 = 92;
    pub const CG_CONTEXT_DRAW_RADIAL_GRADIENT: u32 = 93;
    pub const CG_CONTEXT_DRAW_TILED_IMAGE: u32 = 94;
    pub const CG_CONTEXT_FILL_ELLIPSE: u32 = 95;
    pub const CG_CONTEXT_FILL_PATH: u32 = 96;
    pub const CG_CONTEXT_FILL_RECT: u32 = 97;
    pub const CG_CONTEXT_FILL_RECTS: u32 = 98;
    pub const CG_CONTEXT_GET_CLIP_BOUNDING_BOX: u32 = 99;
    pub const CG_CONTEXT_GET_CTM: u32 = 100;
    pub const CG_CONTEXT_GET_PATH_BOUNDING_BOX: u32 = 101;
    pub const CG_CONTEXT_GET_PATH_CURRENT_POINT: u32 = 102;
    pub const CG_CONTEXT_GET_TEXT_MATRIX: u32 = 103;
    pub const CG_CONTEXT_GET_TEXT_POSITION: u32 = 104;
    pub const CG_CONTEXT_IS_PATH_EMPTY: u32 = 105;
    pub const CG_CONTEXT_MOVE_TO_POINT: u32 = 106;
    pub const CG_CONTEXT_PATH_CONTAINS_POINT: u32 = 107;
    pub const CG_CONTEXT_RELEASE: u32 = 108;
    pub const CG_CONTEXT_RESTORE_GSTATE: u32 = 109;
    pub const CG_CONTEXT_RETAIN: u32 = 110;
    pub const CG_CONTEXT_ROTATE_CTM: u32 = 111;
    pub const CG_CONTEXT_SAVE_GSTATE: u32 = 112;
    pub const CG_CONTEXT_SCALE_CTM: u32 = 113;
    pub const CG_CONTEXT_SELECT_FONT: u32 = 114;
    pub const CG_CONTEXT_SET_ALPHA: u32 = 115;
    pub const CG_CONTEXT_SET_BLEND_MODE: u32 = 116;
    pub const CG_CONTEXT_SET_CMYK_FILL_COLOR: u32 = 117;
    pub const CG_CONTEXT_SET_CMYK_STROKE_COLOR: u32 = 118;
    pub const CG_CONTEXT_SET_FILL_COLOR: u32 = 119;
    pub const CG_CONTEXT_SET_FILL_COLOR_SPACE: u32 = 120;
    pub const CG_CONTEXT_SET_FILL_COLOR_WITH_COLOR: u32 = 121;
    pub const CG_CONTEXT_SET_FONT: u32 = 122;
    pub const CG_CONTEXT_SET_FONT_SIZE: u32 = 123;
    pub const CG_CONTEXT_SET_GRAY_FILL_COLOR: u32 = 124;
    pub const CG_CONTEXT_SET_GRAY_STROKE_COLOR: u32 = 125;
    pub const CG_CONTEXT_SET_LINE_WIDTH: u32 = 126;
    pub const CG_CONTEXT_SET_RGB_FILL_COLOR: u32 = 127;
    pub const CG_CONTEXT_SET_RGB_STROKE_COLOR: u32 = 128;
    pub const CG_CONTEXT_SET_SHADOW: u32 = 129;
    pub const CG_CONTEXT_SET_SHADOW_WITH_COLOR: u32 = 130;
    pub const CG_CONTEXT_SET_STROKE_COLOR: u32 = 131;
    pub const CG_CONTEXT_SET_STROKE_COLOR_SPACE: u32 = 132;
    pub const CG_CONTEXT_SET_STROKE_COLOR_WITH_COLOR: u32 = 133;
    pub const CG_CONTEXT_SET_TEXT_POSITION: u32 = 134;
    pub const CG_CONTEXT_SHOW_TEXT: u32 = 135;
    pub const CG_CONTEXT_SHOW_TEXT_AT_POINT: u32 = 136;
    pub const CG_CONTEXT_STROKE_ELLIPSE: u32 = 137;
    pub const CG_CONTEXT_STROKE_LINE_SEGMENTS: u32 = 138;
    pub const CG_CONTEXT_STROKE_PATH: u32 = 139;
    pub const CG_CONTEXT_STROKE_RECT: u32 = 140;
    pub const CG_CONTEXT_STROKE_RECT_WITH_WIDTH: u32 = 141;
    pub const CG_CONTEXT_TRANSLATE_CTM: u32 = 142;
    pub const CG_DATA_PROVIDER_COPY_DATA: u32 = 143;
    pub const CG_DATA_PROVIDER_CREATE_WITH_CF_DATA: u32 = 144;
    pub const CG_DATA_PROVIDER_CREATE_WITH_DATA: u32 = 145;
    pub const CG_DATA_PROVIDER_CREATE_WITH_FILENAME: u32 = 146;
    pub const CG_DATA_PROVIDER_CREATE_WITH_URL: u32 = 147;
    pub const CG_FONT_COPY_NAME: u32 = 148;
    pub const CG_FONT_CREATE_WITH_DATA_PROVIDER: u32 = 149;
    pub const CG_FONT_CREATE_WITH_FONT_NAME: u32 = 150;
    pub const CG_FONT_GET_ASCENT: u32 = 151;
    pub const CG_FONT_GET_CAP_HEIGHT: u32 = 152;
    pub const CG_FONT_GET_DESCENT: u32 = 153;
    pub const CG_FONT_GET_GLYPH_COUNT: u32 = 154;
    pub const CG_FONT_GET_UNITS_PER_EM: u32 = 155;
    pub const CG_FONT_GET_X_HEIGHT: u32 = 156;
    pub const CG_GET_TYPE_ID: u32 = 157;
    pub const CG_GRADIENT_CREATE_WITH_COLORS: u32 = 158;
    pub const CG_GRADIENT_CREATE_WITH_COLOR_COMPONENTS: u32 = 159;
    pub const CG_IMAGE_CREATE: u32 = 160;
    pub const CG_IMAGE_CREATE_COPY: u32 = 161;
    pub const CG_IMAGE_CREATE_WITH_IMAGE_IN_RECT: u32 = 162;
    pub const CG_IMAGE_CREATE_WITH_JPEG_DATA_PROVIDER: u32 = 163;
    pub const CG_IMAGE_CREATE_WITH_PNG_DATA_PROVIDER: u32 = 164;
    pub const CG_IMAGE_GET_ALPHA_INFO: u32 = 165;
    pub const CG_IMAGE_GET_BITMAP_INFO: u32 = 166;
    pub const CG_IMAGE_GET_BITS_PER_COMPONENT: u32 = 167;
    pub const CG_IMAGE_GET_BITS_PER_PIXEL: u32 = 168;
    pub const CG_IMAGE_GET_BYTES_PER_ROW: u32 = 169;
    pub const CG_IMAGE_GET_COLOR_SPACE: u32 = 170;
    pub const CG_IMAGE_GET_HEIGHT: u32 = 171;
    pub const CG_IMAGE_GET_WIDTH: u32 = 172;
    pub const CG_NOOP: u32 = 173;
    pub const CG_PATH_ADD_ARC: u32 = 174;
    pub const CG_PATH_ADD_ARC_TO_POINT: u32 = 175;
    pub const CG_PATH_ADD_CURVE_TO_POINT: u32 = 176;
    pub const CG_PATH_ADD_ELLIPSE: u32 = 177;
    pub const CG_PATH_ADD_LINES: u32 = 178;
    pub const CG_PATH_ADD_LINE_TO_POINT: u32 = 179;
    pub const CG_PATH_ADD_PATH: u32 = 180;
    pub const CG_PATH_ADD_QUAD_CURVE_TO_POINT: u32 = 181;
    pub const CG_PATH_ADD_RECT: u32 = 182;
    pub const CG_PATH_ADD_RECTS: u32 = 183;
    pub const CG_PATH_ADD_ROUNDED_RECT: u32 = 184;
    pub const CG_PATH_APPLY: u32 = 185;
    pub const CG_PATH_CLOSE_SUBPATH: u32 = 186;
    pub const CG_PATH_CONTAINS_POINT: u32 = 187;
    pub const CG_PATH_CREATE_COPY: u32 = 188;
    pub const CG_PATH_CREATE_MUTABLE: u32 = 189;
    pub const CG_PATH_CREATE_MUTABLE_COPY: u32 = 190;
    pub const CG_PATH_CREATE_WITH_ELLIPSE: u32 = 191;
    pub const CG_PATH_CREATE_WITH_RECT: u32 = 192;
    pub const CG_PATH_CREATE_WITH_ROUNDED_RECT: u32 = 193;
    pub const CG_PATH_CREATE_WITH_TRANSFORMING_PATH: u32 = 194;
    pub const CG_PATH_EQUAL_TO_PATH: u32 = 195;
    pub const CG_PATH_GET_BOUNDING_BOX: u32 = 196;
    pub const CG_PATH_GET_CURRENT_POINT: u32 = 197;
    pub const CG_PATH_IS_EMPTY: u32 = 198;
    pub const CG_PATH_MOVE_TO_POINT: u32 = 199;
    pub const CG_PDF_CONTEXT_CREATE_WITH_URL: u32 = 200;
    pub const CG_POINT_APPLY_AFFINE_TRANSFORM: u32 = 201;
    pub const CG_POINT_EQUAL_TO_POINT: u32 = 202;
    pub const CG_POINT_FROM_STRING: u32 = 203;
    pub const CG_RECT_APPLY_AFFINE_TRANSFORM: u32 = 204;
    pub const CG_RECT_CONTAINS_POINT: u32 = 205;
    pub const CG_RECT_CONTAINS_RECT: u32 = 206;
    pub const CG_RECT_DIVIDE: u32 = 207;
    pub const CG_RECT_EQUAL_TO_RECT: u32 = 208;
    pub const CG_RECT_FROM_STRING: u32 = 209;
    pub const CG_RECT_GET_HEIGHT: u32 = 210;
    pub const CG_RECT_GET_MAX_X: u32 = 211;
    pub const CG_RECT_GET_MAX_Y: u32 = 212;
    pub const CG_RECT_GET_MID_X: u32 = 213;
    pub const CG_RECT_GET_MID_Y: u32 = 214;
    pub const CG_RECT_GET_MIN_X: u32 = 215;
    pub const CG_RECT_GET_MIN_Y: u32 = 216;
    pub const CG_RECT_GET_WIDTH: u32 = 217;
    pub const CG_RECT_INSET: u32 = 218;
    pub const CG_RECT_INTEGRAL: u32 = 219;
    pub const CG_RECT_INTERSECTION: u32 = 220;
    pub const CG_RECT_INTERSECTS_RECT: u32 = 221;
    pub const CG_RECT_IS_EMPTY: u32 = 222;
    pub const CG_RECT_IS_INFINITE: u32 = 223;
    pub const CG_RECT_IS_NULL: u32 = 224;
    pub const CG_RECT_OFFSET: u32 = 225;
    pub const CG_RECT_STANDARDIZE: u32 = 226;
    pub const CG_RECT_UNION: u32 = 227;
    pub const CG_SIZE_APPLY_AFFINE_TRANSFORM: u32 = 228;
    pub const CG_SIZE_EQUAL_TO_SIZE: u32 = 229;
    pub const CG_SIZE_FROM_STRING: u32 = 230;
    pub const NS_STRING_FROM_CG_AFFINE_TRANSFORM: u32 = 231;
    pub const NS_STRING_FROM_CG_POINT: u32 = 232;
    pub const NS_STRING_FROM_CG_RECT: u32 = 233;
    pub const NS_STRING_FROM_CG_SIZE: u32 = 234;
    pub const NS_STRING_FROM_UI_EDGE_INSETS: u32 = 235;
    pub const UI_ACCESSIBILITY_IS_ENABLED: u32 = 236;
    pub const UI_ACCESSIBILITY_IS_ENABLED_1: u32 = 237;
    pub const UI_ACCESSIBILITY_IS_ENABLED_2: u32 = 238;
    pub const UI_ACCESSIBILITY_IS_ENABLED_3: u32 = 239;
    pub const UI_ACCESSIBILITY_IS_ENABLED_4: u32 = 240;
    pub const UI_ACCESSIBILITY_IS_ENABLED_5: u32 = 241;
    pub const UI_ACCESSIBILITY_IS_ENABLED_6: u32 = 242;
    pub const UI_ACCESSIBILITY_IS_ENABLED_7: u32 = 243;
    pub const UI_ACCESSIBILITY_IS_ENABLED_8: u32 = 244;
    pub const UI_ACCESSIBILITY_IS_ENABLED_9: u32 = 245;
    pub const UI_ACCESSIBILITY_IS_ENABLED_10: u32 = 246;
    pub const UI_ACCESSIBILITY_IS_ENABLED_11: u32 = 247;
    pub const UI_ACCESSIBILITY_IS_ENABLED_12: u32 = 248;
    pub const UI_ACCESSIBILITY_IS_ENABLED_13: u32 = 249;
    pub const UI_ACCESSIBILITY_IS_ENABLED_14: u32 = 250;
    pub const UI_ACCESSIBILITY_IS_ENABLED_15: u32 = 251;
    pub const UI_ACCESSIBILITY_IS_ENABLED_16: u32 = 252;
    pub const UI_ACCESSIBILITY_IS_ENABLED_17: u32 = 253;
    pub const UI_ACCESSIBILITY_IS_ENABLED_18: u32 = 254;
    pub const UI_ACCESSIBILITY_IS_ENABLED_19: u32 = 255;
    pub const UI_ACCESSIBILITY_POST_NOTIFICATION: u32 = 257;
    pub const UI_EDGE_INSETS_EQUAL: u32 = 258;
    pub const UI_EDGE_INSETS_FROM_STRING: u32 = 259;
    pub const UI_EDGE_INSETS_INSET_RECT: u32 = 260;
    pub const UI_GRAPHICS_ADD_PDF_DESTINATION: u32 = 261;
    pub const UI_GRAPHICS_BEGIN_IMAGE_CONTEXT: u32 = 262;
    pub const UI_GRAPHICS_BEGIN_IMAGE_CONTEXT_WITH_OPTIONS: u32 = 263;
    pub const UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_DATA: u32 = 264;
    pub const UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_FILE: u32 = 265;
    pub const UI_GRAPHICS_BEGIN_PDF_PAGE: u32 = 266;
    pub const UI_GRAPHICS_BEGIN_PDF_PAGE_WITH_INFO: u32 = 267;
    pub const UI_GRAPHICS_END_IMAGE_CONTEXT: u32 = 268;
    pub const UI_GRAPHICS_END_PDF_CONTEXT: u32 = 269;
    pub const UI_GRAPHICS_GET_CURRENT_CONTEXT: u32 = 270;
    pub const UI_GRAPHICS_GET_IMAGE_FROM_CURRENT_CONTEXT: u32 = 271;
    pub const UI_GRAPHICS_GET_PDF_CONTEXT_BOUNDS: u32 = 272;
    pub const UI_GRAPHICS_POP_CONTEXT: u32 = 273;
    pub const UI_GRAPHICS_PUSH_CONTEXT: u32 = 274;
}

fn c_fn_for_symbol(name: &str) -> Option<u32> {
    if let Some(index) = crate::guest_uikit::guest_fn_for_symbol(name) {
        return Some(index);
    }
    if let Some(index) = crate::guest_quartzcore::layer_fn_for_symbol(name) {
        return Some(index);
    }
    if name == "_IOSGuestNibBridge" {
        return Some(crate::guest_nib::NIB_BRIDGE);
    }
    if let Some(index) = crate::guest_media::media_fn_for_symbol(name) {
        return Some(index);
    }
    if let Some(index) = crate::guest_metal::metal_fn_for_symbol(name) {
        return Some(index);
    }
    if let Some(index) = crate::guest_xpc::xpc_fn_for_symbol(name) {
        return Some(index);
    }
    Some(match name {
        "_UIApplicationMain" => c_fn::UI_APPLICATION_MAIN,
        "_NSStringFromClass" => c_fn::NS_STRING_FROM_CLASS,
        "_NSClassFromString" => c_fn::NS_CLASS_FROM_STRING,
        "_CGAffineTransformMakeScale" => c_fn::CG_AFFINE_TRANSFORM_MAKE_SCALE,
        "_CGAffineTransformMakeTranslation" => c_fn::CG_AFFINE_TRANSFORM_MAKE_TRANSLATION,
        "_UIAccessibilityIsReduceMotionEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_5,
        "_arc4random_uniform" => c_fn::ARC4RANDOM_UNIFORM,
        "_dispatch_async" => c_fn::DISPATCH_ASYNC,
        "_dispatch_sync" => c_fn::DISPATCH_SYNC,
        "_dispatch_once" => c_fn::DISPATCH_ONCE,
        "_dispatch_after" => c_fn::DISPATCH_AFTER,
        "_dispatch_time" => c_fn::DISPATCH_TIME,
        "_dispatch_get_global_queue" => c_fn::DISPATCH_GET_GLOBAL_QUEUE,
        "_dispatch_get_main_queue" => c_fn::DISPATCH_GET_MAIN_QUEUE,
        "_dispatch_queue_create" => c_fn::DISPATCH_QUEUE_CREATE,
        "_dispatch_group_create" => c_fn::DISPATCH_GROUP_CREATE,
        "_dispatch_group_enter" => c_fn::DISPATCH_GROUP_ENTER,
        "_dispatch_group_leave" => c_fn::DISPATCH_GROUP_LEAVE,
        "_dispatch_group_notify" => c_fn::DISPATCH_GROUP_NOTIFY,
        "_dispatch_main" => c_fn::DISPATCH_MAIN,
        "__Block_object_assign" => c_fn::BLOCK_OBJECT_ASSIGN,
        "__Block_object_dispose" => c_fn::BLOCK_OBJECT_DISPOSE,
        "___stack_chk_fail" => c_fn::STACK_CHK_FAIL,
        "__Unwind_Resume" | "_Unwind_Resume" => c_fn::UNWIND_RESUME,
        "___objc_personality_v0" => c_fn::OBJC_PERSONALITY_V0,
        "dyld_stub_binder" => c_fn::DYLD_STUB_BINDER,
        "_NSLog" => c_fn::NS_LOG,
        "_CGAffineTransformConcat" => c_fn::CG_AFFINE_TRANSFORM_CONCAT,
        "_CGAffineTransformEqual" => c_fn::CG_AFFINE_TRANSFORM_EQUAL,
        "_CGAffineTransformFromString" => c_fn::CG_AFFINE_TRANSFORM_FROM_STRING,
        "_CGAffineTransformInvert" => c_fn::CG_AFFINE_TRANSFORM_INVERT,
        "_CGAffineTransformIsIdentity" => c_fn::CG_AFFINE_TRANSFORM_IS_IDENTITY,
        "_CGAffineTransformMake" => c_fn::CG_AFFINE_TRANSFORM_MAKE,
        "_CGAffineTransformMakeRotation" => c_fn::CG_AFFINE_TRANSFORM_MAKE_ROTATION,
        "_CGAffineTransformRotate" => c_fn::CG_AFFINE_TRANSFORM_ROTATE,
        "_CGAffineTransformScale" => c_fn::CG_AFFINE_TRANSFORM_SCALE,
        "_CGAffineTransformTranslate" => c_fn::CG_AFFINE_TRANSFORM_TRANSLATE,
        "_CGBitmapContextCreate" => c_fn::CG_BITMAP_CONTEXT_CREATE,
        "_CGBitmapContextCreateImage" => c_fn::CG_BITMAP_CONTEXT_CREATE_IMAGE,
        "_CGBitmapContextGetAlphaInfo" => c_fn::CG_BITMAP_CONTEXT_GET_ALPHA_INFO,
        "_CGBitmapContextGetBitmapInfo" => c_fn::CG_BITMAP_CONTEXT_GET_BITMAP_INFO,
        "_CGBitmapContextGetBitsPerComponent" => c_fn::CG_BITMAP_CONTEXT_GET_BITS_PER_COMPONENT,
        "_CGBitmapContextGetBitsPerPixel" => c_fn::CG_BITMAP_CONTEXT_GET_BITS_PER_PIXEL,
        "_CGBitmapContextGetBytesPerRow" => c_fn::CG_BITMAP_CONTEXT_GET_BYTES_PER_ROW,
        "_CGBitmapContextGetColorSpace" => c_fn::CG_BITMAP_CONTEXT_GET_COLOR_SPACE,
        "_CGBitmapContextGetData" => c_fn::CG_BITMAP_CONTEXT_GET_DATA,
        "_CGBitmapContextGetHeight" => c_fn::CG_BITMAP_CONTEXT_GET_HEIGHT,
        "_CGBitmapContextGetWidth" => c_fn::CG_BITMAP_CONTEXT_GET_WIDTH,
        "_CGColorCreate" => c_fn::CG_COLOR_CREATE,
        "_CGColorCreateCopy" => c_fn::CG_COLOR_CREATE_COPY,
        "_CGColorCreateCopyWithAlpha" => c_fn::CG_COLOR_CREATE_COPY_WITH_ALPHA,
        "_CGColorCreateGenericCMYK" => c_fn::CG_COLOR_CREATE_GENERIC_CMYK,
        "_CGColorCreateGenericGray" => c_fn::CG_COLOR_CREATE_GENERIC_GRAY,
        "_CGColorCreateGenericRGB" => c_fn::CG_COLOR_CREATE_GENERIC_RGB,
        "_CGColorCreateWithPattern" => c_fn::CG_COLOR_CREATE_WITH_PATTERN,
        "_CGColorEqualToColor" => c_fn::CG_COLOR_EQUAL_TO_COLOR,
        "_CGColorGetAlpha" => c_fn::CG_COLOR_GET_ALPHA,
        "_CGColorGetColorSpace" => c_fn::CG_COLOR_GET_COLOR_SPACE,
        "_CGColorGetComponents" => c_fn::CG_COLOR_GET_COMPONENTS,
        "_CGColorGetNumberOfComponents" => c_fn::CG_COLOR_GET_NUMBER_OF_COMPONENTS,
        "_CGColorSpaceCopyName" => c_fn::CG_COLOR_SPACE_COPY_NAME,
        "_CGColorSpaceCreateDeviceCMYK" => c_fn::CG_COLOR_SPACE_CREATE_DEVICE_CMYK,
        "_CGColorSpaceCreateDeviceGray" => c_fn::CG_COLOR_SPACE_CREATE_DEVICE_GRAY,
        "_CGColorSpaceCreateDeviceRGB" => c_fn::CG_COLOR_SPACE_CREATE_DEVICE_RGB,
        "_CGColorSpaceGetModel" => c_fn::CG_COLOR_SPACE_GET_MODEL,
        "_CGColorSpaceGetNumberOfComponents" => c_fn::CG_COLOR_SPACE_GET_NUMBER_OF_COMPONENTS,
        "_CGContextAddArc" => c_fn::CG_CONTEXT_ADD_ARC,
        "_CGContextAddArcToPoint" => c_fn::CG_CONTEXT_ADD_ARC_TO_POINT,
        "_CGContextAddCurveToPoint" => c_fn::CG_CONTEXT_ADD_CURVE_TO_POINT,
        "_CGContextAddEllipse" => c_fn::CG_CONTEXT_ADD_ELLIPSE,
        "_CGContextAddLines" => c_fn::CG_CONTEXT_ADD_LINES,
        "_CGContextAddLineToPoint" => c_fn::CG_CONTEXT_ADD_LINE_TO_POINT,
        "_CGContextAddPath" => c_fn::CG_CONTEXT_ADD_PATH,
        "_CGContextAddQuadCurveToPoint" => c_fn::CG_CONTEXT_ADD_QUAD_CURVE_TO_POINT,
        "_CGContextAddRect" => c_fn::CG_CONTEXT_ADD_RECT,
        "_CGContextAddRects" => c_fn::CG_CONTEXT_ADD_RECTS,
        "_CGContextBeginPath" => c_fn::CG_CONTEXT_BEGIN_PATH,
        "_CGContextClearRect" => c_fn::CG_CONTEXT_CLEAR_RECT,
        "_CGContextClip" => c_fn::CG_CONTEXT_CLIP,
        "_CGContextClipToRect" => c_fn::CG_CONTEXT_CLIP_TO_RECT,
        "_CGContextClipToRects" => c_fn::CG_CONTEXT_CLIP_TO_RECTS,
        "_CGContextClosePath" => c_fn::CG_CONTEXT_CLOSE_PATH,
        "_CGContextConcatCTM" => c_fn::CG_CONTEXT_CONCAT_CTM,
        "_CGContextConvertPointToDevice" => c_fn::CG_CONTEXT_CONVERT_POINT_TO_DEVICE,
        "_CGContextConvertPointToUser" => c_fn::CG_CONTEXT_CONVERT_POINT_TO_USER,
        "_CGContextConvertRectToDevice" => c_fn::CG_CONTEXT_CONVERT_RECT_TO_DEVICE,
        "_CGContextConvertRectToUser" => c_fn::CG_CONTEXT_CONVERT_RECT_TO_USER,
        "_CGContextConvertSizeToDevice" => c_fn::CG_CONTEXT_CONVERT_SIZE_TO_DEVICE,
        "_CGContextConvertSizeToUser" => c_fn::CG_CONTEXT_CONVERT_SIZE_TO_USER,
        "_CGContextCopyPath" => c_fn::CG_CONTEXT_COPY_PATH,
        "_CGContextDrawImage" => c_fn::CG_CONTEXT_DRAW_IMAGE,
        "_CGContextDrawLinearGradient" => c_fn::CG_CONTEXT_DRAW_LINEAR_GRADIENT,
        "_CGContextDrawPath" => c_fn::CG_CONTEXT_DRAW_PATH,
        "_CGContextDrawRadialGradient" => c_fn::CG_CONTEXT_DRAW_RADIAL_GRADIENT,
        "_CGContextDrawTiledImage" => c_fn::CG_CONTEXT_DRAW_TILED_IMAGE,
        "_CGContextFillEllipse" => c_fn::CG_CONTEXT_FILL_ELLIPSE,
        "_CGContextFillPath" => c_fn::CG_CONTEXT_FILL_PATH,
        "_CGContextFillRect" => c_fn::CG_CONTEXT_FILL_RECT,
        "_CGContextFillRects" => c_fn::CG_CONTEXT_FILL_RECTS,
        "_CGContextGetClipBoundingBox" => c_fn::CG_CONTEXT_GET_CLIP_BOUNDING_BOX,
        "_CGContextGetCTM" => c_fn::CG_CONTEXT_GET_CTM,
        "_CGContextGetPathBoundingBox" => c_fn::CG_CONTEXT_GET_PATH_BOUNDING_BOX,
        "_CGContextGetPathCurrentPoint" => c_fn::CG_CONTEXT_GET_PATH_CURRENT_POINT,
        "_CGContextGetTextMatrix" => c_fn::CG_CONTEXT_GET_TEXT_MATRIX,
        "_CGContextGetTextPosition" => c_fn::CG_CONTEXT_GET_TEXT_POSITION,
        "_CGContextIsPathEmpty" => c_fn::CG_CONTEXT_IS_PATH_EMPTY,
        "_CGContextMoveToPoint" => c_fn::CG_CONTEXT_MOVE_TO_POINT,
        "_CGContextPathContainsPoint" => c_fn::CG_CONTEXT_PATH_CONTAINS_POINT,
        "_CGContextRelease" => c_fn::CG_CONTEXT_RELEASE,
        "_CGContextRestoreGstate" => c_fn::CG_CONTEXT_RESTORE_GSTATE,
        "_CGContextRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGContextRotateCTM" => c_fn::CG_CONTEXT_ROTATE_CTM,
        "_CGContextSaveGstate" => c_fn::CG_CONTEXT_SAVE_GSTATE,
        "_CGContextScaleCTM" => c_fn::CG_CONTEXT_SCALE_CTM,
        "_CGContextSelectFont" => c_fn::CG_CONTEXT_SELECT_FONT,
        "_CGContextSetAlpha" => c_fn::CG_CONTEXT_SET_ALPHA,
        "_CGContextSetBlendMode" => c_fn::CG_CONTEXT_SET_BLEND_MODE,
        "_CGContextSetCMYKFillColor" => c_fn::CG_CONTEXT_SET_CMYK_FILL_COLOR,
        "_CGContextSetCMYKStrokeColor" => c_fn::CG_CONTEXT_SET_CMYK_STROKE_COLOR,
        "_CGContextSetFillColor" => c_fn::CG_CONTEXT_SET_FILL_COLOR,
        "_CGContextSetFillColorSpace" => c_fn::CG_CONTEXT_SET_FILL_COLOR_SPACE,
        "_CGContextSetFillColorWithColor" => c_fn::CG_CONTEXT_SET_FILL_COLOR_WITH_COLOR,
        "_CGContextSetFont" => c_fn::CG_CONTEXT_SET_FONT,
        "_CGContextSetFontSize" => c_fn::CG_CONTEXT_SET_FONT_SIZE,
        "_CGContextSetGrayFillColor" => c_fn::CG_CONTEXT_SET_GRAY_FILL_COLOR,
        "_CGContextSetGrayStrokeColor" => c_fn::CG_CONTEXT_SET_GRAY_STROKE_COLOR,
        "_CGContextSetLineWidth" => c_fn::CG_CONTEXT_SET_LINE_WIDTH,
        "_CGContextSetRGBFillColor" => c_fn::CG_CONTEXT_SET_RGB_FILL_COLOR,
        "_CGContextSetRGBStrokeColor" => c_fn::CG_CONTEXT_SET_RGB_STROKE_COLOR,
        "_CGContextSetShadow" => c_fn::CG_CONTEXT_SET_SHADOW,
        "_CGContextSetShadowWithColor" => c_fn::CG_CONTEXT_SET_SHADOW_WITH_COLOR,
        "_CGContextSetStrokeColor" => c_fn::CG_CONTEXT_SET_STROKE_COLOR,
        "_CGContextSetStrokeColorSpace" => c_fn::CG_CONTEXT_SET_STROKE_COLOR_SPACE,
        "_CGContextSetStrokeColorWithColor" => c_fn::CG_CONTEXT_SET_STROKE_COLOR_WITH_COLOR,
        "_CGContextSetTextPosition" => c_fn::CG_CONTEXT_SET_TEXT_POSITION,
        "_CGContextShowText" => c_fn::CG_CONTEXT_SHOW_TEXT,
        "_CGContextShowTextAtPoint" => c_fn::CG_CONTEXT_SHOW_TEXT_AT_POINT,
        "_CGContextStrokeEllipse" => c_fn::CG_CONTEXT_STROKE_ELLIPSE,
        "_CGContextStrokeLineSegments" => c_fn::CG_CONTEXT_STROKE_LINE_SEGMENTS,
        "_CGContextStrokePath" => c_fn::CG_CONTEXT_STROKE_PATH,
        "_CGContextStrokeRect" => c_fn::CG_CONTEXT_STROKE_RECT,
        "_CGContextStrokeRectWithWidth" => c_fn::CG_CONTEXT_STROKE_RECT_WITH_WIDTH,
        "_CGContextTranslateCTM" => c_fn::CG_CONTEXT_TRANSLATE_CTM,
        "_CGDataProviderCopyData" => c_fn::CG_DATA_PROVIDER_COPY_DATA,
        "_CGDataProviderCreateWithCFData" => c_fn::CG_DATA_PROVIDER_CREATE_WITH_CF_DATA,
        "_CGDataProviderCreateWithData" => c_fn::CG_DATA_PROVIDER_CREATE_WITH_DATA,
        "_CGDataProviderCreateWithFilename" => c_fn::CG_DATA_PROVIDER_CREATE_WITH_FILENAME,
        "_CGDataProviderCreateWithURL" => c_fn::CG_DATA_PROVIDER_CREATE_WITH_URL,
        "_CGFontCopyName" => c_fn::CG_FONT_COPY_NAME,
        "_CGFontCreateWithDataProvider" => c_fn::CG_FONT_CREATE_WITH_DATA_PROVIDER,
        "_CGFontCreateWithFontName" => c_fn::CG_FONT_CREATE_WITH_FONT_NAME,
        "_CGFontGetAscent" => c_fn::CG_FONT_GET_ASCENT,
        "_CGFontGetCapHeight" => c_fn::CG_FONT_GET_CAP_HEIGHT,
        "_CGFontGetDescent" => c_fn::CG_FONT_GET_DESCENT,
        "_CGFontGetGlyphCount" => c_fn::CG_FONT_GET_GLYPH_COUNT,
        "_CGFontGetUnitsPerEm" => c_fn::CG_FONT_GET_UNITS_PER_EM,
        "_CGFontGetXHeight" => c_fn::CG_FONT_GET_X_HEIGHT,
        "_CGGradientCreateWithColors" => c_fn::CG_GRADIENT_CREATE_WITH_COLORS,
        "_CGGradientCreateWithColorComponents" => c_fn::CG_GRADIENT_CREATE_WITH_COLOR_COMPONENTS,
        "_CGImageCreate" => c_fn::CG_IMAGE_CREATE,
        "_CGImageCreateCopy" => c_fn::CG_IMAGE_CREATE_COPY,
        "_CGImageCreateWithImageInRect" => c_fn::CG_IMAGE_CREATE_WITH_IMAGE_IN_RECT,
        "_CGImageCreateWithJPEGDataProvider" => c_fn::CG_IMAGE_CREATE_WITH_JPEG_DATA_PROVIDER,
        "_CGImageCreateWithPNGDataProvider" => c_fn::CG_IMAGE_CREATE_WITH_PNG_DATA_PROVIDER,
        "_CGImageGetAlphaInfo" => c_fn::CG_IMAGE_GET_ALPHA_INFO,
        "_CGImageGetBitmapInfo" => c_fn::CG_IMAGE_GET_BITMAP_INFO,
        "_CGImageGetBitsPerComponent" => c_fn::CG_IMAGE_GET_BITS_PER_COMPONENT,
        "_CGImageGetBitsPerPixel" => c_fn::CG_IMAGE_GET_BITS_PER_PIXEL,
        "_CGImageGetBytesPerRow" => c_fn::CG_IMAGE_GET_BYTES_PER_ROW,
        "_CGImageGetColorSpace" => c_fn::CG_IMAGE_GET_COLOR_SPACE,
        "_CGImageGetHeight" => c_fn::CG_IMAGE_GET_HEIGHT,
        "_CGImageGetWidth" => c_fn::CG_IMAGE_GET_WIDTH,
        "_CGPathAddArc" => c_fn::CG_PATH_ADD_ARC,
        "_CGPathAddArcToPoint" => c_fn::CG_PATH_ADD_ARC_TO_POINT,
        "_CGPathAddCurveToPoint" => c_fn::CG_PATH_ADD_CURVE_TO_POINT,
        "_CGPathAddEllipse" => c_fn::CG_PATH_ADD_ELLIPSE,
        "_CGPathAddLines" => c_fn::CG_PATH_ADD_LINES,
        "_CGPathAddLineToPoint" => c_fn::CG_PATH_ADD_LINE_TO_POINT,
        "_CGPathAddPath" => c_fn::CG_PATH_ADD_PATH,
        "_CGPathAddQuadCurveToPoint" => c_fn::CG_PATH_ADD_QUAD_CURVE_TO_POINT,
        "_CGPathAddRect" => c_fn::CG_PATH_ADD_RECT,
        "_CGPathAddRects" => c_fn::CG_PATH_ADD_RECTS,
        "_CGPathAddRoundedRect" => c_fn::CG_PATH_ADD_ROUNDED_RECT,
        "_CGPathApply" => c_fn::CG_PATH_APPLY,
        "_CGPathCloseSubpath" => c_fn::CG_PATH_CLOSE_SUBPATH,
        "_CGPathContainsPoint" => c_fn::CG_PATH_CONTAINS_POINT,
        "_CGPathCreateCopy" => c_fn::CG_PATH_CREATE_COPY,
        "_CGPathCreateMutable" => c_fn::CG_PATH_CREATE_MUTABLE,
        "_CGPathCreateMutableCopy" => c_fn::CG_PATH_CREATE_MUTABLE_COPY,
        "_CGPathCreateWithEllipse" => c_fn::CG_PATH_CREATE_WITH_ELLIPSE,
        "_CGPathCreateWithRect" => c_fn::CG_PATH_CREATE_WITH_RECT,
        "_CGPathCreateWithRoundedRect" => c_fn::CG_PATH_CREATE_WITH_ROUNDED_RECT,
        "_CGPathCreateWithTransformingPath" => c_fn::CG_PATH_CREATE_WITH_TRANSFORMING_PATH,
        "_CGPathEqualToPath" => c_fn::CG_PATH_EQUAL_TO_PATH,
        "_CGPathGetBoundingBox" => c_fn::CG_PATH_GET_BOUNDING_BOX,
        "_CGPathGetCurrentPoint" => c_fn::CG_PATH_GET_CURRENT_POINT,
        "_CGPathIsEmpty" => c_fn::CG_PATH_IS_EMPTY,
        "_CGPathMoveToPoint" => c_fn::CG_PATH_MOVE_TO_POINT,
        "_CGPDFContextCreateWithURL" => c_fn::CG_PDF_CONTEXT_CREATE_WITH_URL,
        "_CGPointApplyAffineTransform" => c_fn::CG_POINT_APPLY_AFFINE_TRANSFORM,
        "_CGPointEqualToPoint" => c_fn::CG_POINT_EQUAL_TO_POINT,
        "_CGPointFromString" => c_fn::CG_POINT_FROM_STRING,
        "_CGRectApplyAffineTransform" => c_fn::CG_RECT_APPLY_AFFINE_TRANSFORM,
        "_CGRectContainsPoint" => c_fn::CG_RECT_CONTAINS_POINT,
        "_CGRectContainsRect" => c_fn::CG_RECT_CONTAINS_RECT,
        "_CGRectDivide" => c_fn::CG_RECT_DIVIDE,
        "_CGRectEqualToRect" => c_fn::CG_RECT_EQUAL_TO_RECT,
        "_CGRectFromString" => c_fn::CG_RECT_FROM_STRING,
        "_CGRectGetHeight" => c_fn::CG_RECT_GET_HEIGHT,
        "_CGRectGetMaxX" => c_fn::CG_RECT_GET_MAX_X,
        "_CGRectGetMaxY" => c_fn::CG_RECT_GET_MAX_Y,
        "_CGRectGetMidX" => c_fn::CG_RECT_GET_MID_X,
        "_CGRectGetMidY" => c_fn::CG_RECT_GET_MID_Y,
        "_CGRectGetMinX" => c_fn::CG_RECT_GET_MIN_X,
        "_CGRectGetMinY" => c_fn::CG_RECT_GET_MIN_Y,
        "_CGRectGetWidth" => c_fn::CG_RECT_GET_WIDTH,
        "_CGRectInset" => c_fn::CG_RECT_INSET,
        "_CGRectIntegral" => c_fn::CG_RECT_INTEGRAL,
        "_CGRectIntersection" => c_fn::CG_RECT_INTERSECTION,
        "_CGRectIntersectsRect" => c_fn::CG_RECT_INTERSECTS_RECT,
        "_CGRectIsEmpty" => c_fn::CG_RECT_IS_EMPTY,
        "_CGRectIsInfinite" => c_fn::CG_RECT_IS_INFINITE,
        "_CGRectIsNull" => c_fn::CG_RECT_IS_NULL,
        "_CGRectOffset" => c_fn::CG_RECT_OFFSET,
        "_CGRectStandardize" => c_fn::CG_RECT_STANDARDIZE,
        "_CGRectUnion" => c_fn::CG_RECT_UNION,
        "_CGSizeApplyAffineTransform" => c_fn::CG_SIZE_APPLY_AFFINE_TRANSFORM,
        "_CGSizeEqualToSize" => c_fn::CG_SIZE_EQUAL_TO_SIZE,
        "_CGSizeFromString" => c_fn::CG_SIZE_FROM_STRING,
        "_NSStringFromCGAffineTransform" => c_fn::NS_STRING_FROM_CG_AFFINE_TRANSFORM,
        "_NSStringFromCGPoint" => c_fn::NS_STRING_FROM_CG_POINT,
        "_NSStringFromCGRect" => c_fn::NS_STRING_FROM_CG_RECT,
        "_NSStringFromCGSize" => c_fn::NS_STRING_FROM_CG_SIZE,
        "_NSStringFromUIEdgeInsets" => c_fn::NS_STRING_FROM_UI_EDGE_INSETS,
        "_UIAccessibilityPostNotification" => c_fn::UI_ACCESSIBILITY_POST_NOTIFICATION,
        "_UIEdgeInsetsEqual" => c_fn::UI_EDGE_INSETS_EQUAL,
        "_UIEdgeInsetsFromString" => c_fn::UI_EDGE_INSETS_FROM_STRING,
        "_UIEdgeInsetsInsetRect" => c_fn::UI_EDGE_INSETS_INSET_RECT,
        "_UIGraphicsAddPDFDestination" => c_fn::UI_GRAPHICS_ADD_PDF_DESTINATION,
        "_UIGraphicsBeginImageContext" => c_fn::UI_GRAPHICS_BEGIN_IMAGE_CONTEXT,
        "_UIGraphicsBeginImageContextWithOptions" => c_fn::UI_GRAPHICS_BEGIN_IMAGE_CONTEXT_WITH_OPTIONS,
        "_UIGraphicsBeginPDFContextToData" => c_fn::UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_DATA,
        "_UIGraphicsBeginPDFContextToFile" => c_fn::UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_FILE,
        "_UIGraphicsBeginPDFPage" => c_fn::UI_GRAPHICS_BEGIN_PDF_PAGE,
        "_UIGraphicsBeginPDFPageWithInfo" => c_fn::UI_GRAPHICS_BEGIN_PDF_PAGE_WITH_INFO,
        "_UIGraphicsEndImageContext" => c_fn::UI_GRAPHICS_END_IMAGE_CONTEXT,
        "_UIGraphicsEndPDFContext" => c_fn::UI_GRAPHICS_END_PDF_CONTEXT,
        "_UIGraphicsGetCurrentContext" => c_fn::UI_GRAPHICS_GET_CURRENT_CONTEXT,
        "_UIGraphicsGetImageFromCurrentImageContext" => c_fn::UI_GRAPHICS_GET_IMAGE_FROM_CURRENT_CONTEXT,
        "_UIGraphicsGetPDFContextBounds" => c_fn::UI_GRAPHICS_GET_PDF_CONTEXT_BOUNDS,
        "_UIGraphicsPopContext" => c_fn::UI_GRAPHICS_POP_CONTEXT,
        "_UIGraphicsPushContext" => c_fn::UI_GRAPHICS_PUSH_CONTEXT,
        "_UIAccessibilityIsVoiceOverRunning" => c_fn::UI_ACCESSIBILITY_IS_ENABLED,
        "_UIAccessibilityIsBoldTextEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_1,
        "_UIAccessibilityIsDarkerSystemColorsEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_2,
        "_UIAccessibilityIsGrayscaleEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_3,
        "_UIAccessibilityIsInvertColorsEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_4,
        "_UIAccessibilityIsReduceTransparencyEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_6,
        "_UIAccessibilityIsButtonShapesEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_7,
        "_UIAccessibilityIsDifferentiateWithoutColorEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_8,
        "_UIAccessibilityIsShakeToUndoEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_9,
        "_UIAccessibilityIsClosedCaptioningEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_10,
        "_UIAccessibilityIsMonoAudioEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_11,
        "_UIAccessibilityIsSpeakScreenEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_12,
        "_UIAccessibilityIsSpeakSelectionEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_13,
        "_UIAccessibilityIsAssistiveTouchRunning" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_14,
        "_UIAccessibilityIsGuidedAccessEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_15,
        "_UIAccessibilityIsSwitchControlRunning" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_16,
        "_UIAccessibilityIsOnOffSwitchLabelsEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_17,
        "_UIAccessibilityIsVideoAutoplayEnabled" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_18,
        "_UIAccessibilityPrefersCrossFadeTransitions" => c_fn::UI_ACCESSIBILITY_IS_ENABLED_19,
        "_CGColorGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGContextGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGImageGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGPathGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGColorSpaceGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGFontGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGGradientGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGDataProviderGetTypeID" => c_fn::CG_GET_TYPE_ID,
        "_CGContextSetLineCap" => c_fn::CG_NOOP,
        "_CGContextSetLineJoin" => c_fn::CG_NOOP,
        "_CGContextSetMiterLimit" => c_fn::CG_NOOP,
        "_CGContextSetLineDash" => c_fn::CG_NOOP,
        "_CGContextSetShouldAntialias" => c_fn::CG_NOOP,
        "_CGContextSetTextDrawingMode" => c_fn::CG_NOOP,
        "_CGContextSetInterpolationQuality" => c_fn::CG_NOOP,
        "_CGContextSetFlatness" => c_fn::CG_NOOP,
        "_CGContextSetAllowsAntialiasing" => c_fn::CG_NOOP,
        "_CGContextSetAllowsFontSmoothing" => c_fn::CG_NOOP,
        "_CGContextSetShouldSmoothFonts" => c_fn::CG_NOOP,
        "_CGContextSetShouldSubpixelPositionFonts" => c_fn::CG_NOOP,
        "_CGContextSetShouldSubpixelQuantizeFonts" => c_fn::CG_NOOP,
        "_CGContextSetTextMatrix" => c_fn::CG_NOOP,
        "_CGContextSetCharacterSpacing" => c_fn::CG_NOOP,
        "_CGColorSpaceRelease" => c_fn::CG_NOOP,
        "_CGColorRelease" => c_fn::CG_NOOP,
        "_CGImageRelease" => c_fn::CG_NOOP,
        "_CGPathRelease" => c_fn::CG_NOOP,
        "_CGFontRelease" => c_fn::CG_NOOP,
        "_CGGradientRelease" => c_fn::CG_NOOP,
        "_CGDataProviderRelease" => c_fn::CG_NOOP,
        "_CGContextSetRenderingIntent" => c_fn::CG_NOOP,
        "_CGContextSetShouldUseFontSmoothing" => c_fn::CG_NOOP,
        "_CGColorRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGImageRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGPathRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGFontRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGGradientRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGDataProviderRetain" => c_fn::CG_CONTEXT_RETAIN,
        "_CGColorSpaceRetain" => c_fn::CG_CONTEXT_RETAIN,
        _ => return crate::guest_libsystem::libsys_fn_for_symbol(name),
    })
}

pub struct HleCFns {
    state: Rc<RefCell<HleState>>,
}

impl CFnHandler for HleCFns {
    fn call_c_fn(
        &mut self,
        core: &mut BridgeCore,
        index: u32,
        gate: &mut DirectGate,
    ) -> Result<(), BridgeError> {
        call_c_fn(&self.state, core, index, gate)
    }
}

fn run_block(core: &mut BridgeCore, block: u64) -> Result<(), BridgeError> {
    if block == 0 {
        return Ok(());
    }
    let copied = core.copy_block(block)?;
    core.call_guest_block(copied, &[], &[])?;
    Ok(())
}

/// Call one guest delegate method when the delegate class
/// implements it.
fn call_delegate_method(
    core: &mut BridgeCore,
    class: &str,
    delegate: u64,
    selector: &str,
    int_args: &[u64],
) -> Result<(), BridgeError> {
    let Some(method) = core.guest_imp(class, selector, false) else {
        return Ok(());
    };
    let imp = method.imp;
    let sel = core.intern_selector(selector);
    let mut ints = [0u64; 6];
    ints[..int_args.len()].copy_from_slice(int_args);
    let args = MsgSendArgs {
        ints,
        floats: [0; 8],
        stack: [0; 8],
    };
    core.call_guest_method(imp, delegate, sel, &args, 0)?;
    Ok(())
}

/// UIApplicationMain: record the call, instantiate the guest
/// delegate, and run its launch methods in guest code
/// (willFinish, didFinish, then the host lifecycle, then
/// didBecomeActive). Without a guest delegate the host launch
/// sequence runs alone, as in R1.
fn ui_application_main(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    let argv0 = if x[1] != 0 {
        core.read_u64(x[1])
            .ok()
            .and_then(|ptr| core.read_cstr(ptr).ok())
    } else {
        None
    };
    let (principal, delegate_name) = {
        let mut state = cell.borrow_mut();
        let principal = state.nsstring_value_of(core, x[2]);
        let delegate = state.nsstring_value_of(core, x[3]);
        state.main_record = Some(MainRecord {
            argc: x[0],
            argv0,
            principal_class_name: principal.clone(),
            delegate_class_name: delegate.clone(),
        });
        (principal, delegate)
    };
    let principal = principal.or_else(|| cell.borrow().principal_class_name.clone());
    let mut app_addr = core.object_addr_for("UIApplication", 1);
    if let Some(name) = &principal {
        if core.is_guest_class(name) && guest_class_inherits(core, name, "UIApplication") {
            let guest_app = core.alloc_guest_object(name)?;
            let guest_app = if let Some(method) = core.guest_imp(name, "init", false) {
                let imp = method.imp;
                let sel = core.intern_selector("init");
                let args = MsgSendArgs {
                    ints: [0; 6],
                    floats: [0; 8],
                    stack: [0; 8],
                };
                let ret = core.call_guest_method(imp, guest_app, sel, &args, 0)?;
                if ret.x0 != 0 {
                    ret.x0
                } else {
                    guest_app
                }
            } else {
                guest_app
            };
            cell.borrow_mut().app_object_addr = guest_app;
            app_addr = guest_app;
        }
    }
    let mut launched_guest = false;
    if let Some(name) = &delegate_name {
        if core.is_guest_class(name) {
            launched_guest = true;
            let delegate = core.alloc_guest_object(name)?;
            let delegate = if let Some(method) = core.guest_imp(name, "init", false) {
                let imp = method.imp;
                let sel = core.intern_selector("init");
                let args = MsgSendArgs {
                    ints: [0; 6],
                    floats: [0; 8],
                    stack: [0; 8],
                };
                let ret = core.call_guest_method(imp, delegate, sel, &args, 0)?;
                if ret.x0 != 0 {
                    ret.x0
                } else {
                    delegate
                }
            } else {
                delegate
            };
            cell.borrow_mut().app_delegate_addr = delegate;
            let options = {
                let mut state = cell.borrow_mut();
                let id = state.foundation.nsdictionary(&[]).unwrap_or(ObjectId(0));
                if id.0 == 0 {
                    0
                } else {
                    core.object_addr_for("NSDictionary", id.0)
                }
            };
            call_delegate_method(
                core,
                name,
                delegate,
                "application:willFinishLaunchingWithOptions:",
                &[app_addr, options],
            )?;
            call_delegate_method(
                core,
                name,
                delegate,
                "application:didFinishLaunchingWithOptions:",
                &[app_addr, options],
            )?;
            cell.borrow_mut().app.launch();
            crate::guest_nib::storyboard_launch_if_needed(cell, core)?;
            call_delegate_method(
                core,
                name,
                delegate,
                "applicationDidBecomeActive:",
                &[app_addr],
            )?;
        }
    }
    if !launched_guest {
        let existing = cell.borrow().app_delegate_addr;
        if existing != 0 {
            if let Some(class) = core.class_name(existing).map(|s| s.to_string()) {
                launched_guest = true;
                let options = {
                    let mut state = cell.borrow_mut();
                    let id = state.foundation.nsdictionary(&[]).unwrap_or(ObjectId(0));
                    if id.0 == 0 {
                        0
                    } else {
                        core.object_addr_for("NSDictionary", id.0)
                    }
                };
                call_delegate_method(
                    core,
                    &class,
                    existing,
                    "application:willFinishLaunchingWithOptions:",
                    &[app_addr, options],
                )?;
                call_delegate_method(
                    core,
                    &class,
                    existing,
                    "application:didFinishLaunchingWithOptions:",
                    &[app_addr, options],
                )?;
                cell.borrow_mut().app.launch();
                crate::guest_nib::storyboard_launch_if_needed(cell, core)?;
                call_delegate_method(
                    core,
                    &class,
                    existing,
                    "applicationDidBecomeActive:",
                    &[app_addr],
                )?;
            }
        }
    }
    if !launched_guest {
        cell.borrow_mut().app.launch();
        crate::guest_nib::storyboard_launch_if_needed(cell, core)?;
    }
    gate.x[0] = 0;
    Ok(())
}

fn call_c_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    // Guest bridge ranges dispatch before libSystem: the
    // guest UIKit table (275..=395) predates the libSystem
    // table, and the QuartzCore table sits after it.
    // APPLICATION_MAIN (300) sits inside the UIKit range
    // but is served here, not by call_guest_fn.
    if index == crate::guest_uikit::guest_fn::APPLICATION_MAIN {
        return ui_application_main(cell, core, gate);
    }
    if (crate::guest_uikit::guest_fn::VIEW_CREATED
        ..=crate::guest_uikit::guest_fn::PICKER_SET_SHOWS)
        .contains(&index)
    {
        return crate::guest_uikit::call_guest_fn(cell, core, index, gate);
    }
    if index == crate::guest_uikit::guest_fn::GESTURE_BRIDGE {
        return crate::guest_uikit::call_guest_fn(cell, core, index, gate);
    }
    if (crate::guest_quartzcore::layer_fn::FIRST..=crate::guest_quartzcore::layer_fn::LAST)
        .contains(&index)
    {
        return crate::guest_quartzcore::call_layer_fn(cell, core, index, gate);
    }
    if index == crate::guest_nib::NIB_BRIDGE {
        return crate::guest_nib::call_nib_fn(cell, core, gate);
    }
    if index == crate::guest_media::MEDIA_BRIDGE {
        return crate::guest_media::call_media_fn(cell, core, gate);
    }
    if index == crate::guest_metal::METAL_BRIDGE {
        return crate::guest_metal::call_metal_fn(cell, core, gate);
    }
    if index == crate::guest_xpc::XPC_BRIDGE {
        return crate::guest_xpc::call_xpc_fn(cell, core, gate);
    }
    if index >= crate::guest_libsystem::libsys_fn::FIRST
        && index <= crate::guest_libsystem::libsys_fn::LAST
    {
        return crate::guest_libsystem::call_libsys_fn(cell, core, index, gate);
    }
    // Arms that run guest code take the state borrow only in
    // short scopes, never across guest entry.
    match index {
        c_fn::UI_APPLICATION_MAIN => {
            return ui_application_main(cell, core, gate);
        }
        crate::guest_uikit::guest_fn::APPLICATION_MAIN => {
            return ui_application_main(cell, core, gate);
        }
        crate::guest_uikit::guest_fn::VIEW_CREATED
            ..=crate::guest_uikit::guest_fn::PICKER_SET_SHOWS => {
            return crate::guest_uikit::call_guest_fn(cell, core, index, gate);
        }
        // GCD runs synchronously on the calling path: blocks
        // execute before the dispatch call returns. Real queue
        // scheduling is later work.
        c_fn::DISPATCH_ASYNC | c_fn::DISPATCH_SYNC => {
            run_block(core, x[1])?;
            gate.x[0] = 0;
            return Ok(());
        }
        c_fn::DISPATCH_ONCE => {
            let predicate = core.read_u64(x[0]).unwrap_or(0);
            if predicate != u64::MAX {
                run_block(core, x[1])?;
                core.write_u64(x[0], u64::MAX);
            }
            gate.x[0] = 0;
            return Ok(());
        }
        c_fn::DISPATCH_AFTER => {
            run_block(core, x[2])?;
            gate.x[0] = 0;
            return Ok(());
        }
        c_fn::DISPATCH_GROUP_LEAVE => {
            let ready = {
                let mut state = cell.borrow_mut();
                let mut ready = Vec::new();
                if let Some(group) = state.groups.get_mut(&x[0]) {
                    group.count -= 1;
                    if group.count <= 0 {
                        ready = std::mem::take(&mut group.pending_blocks);
                    }
                }
                ready
            };
            for block in ready {
                run_block(core, block)?;
            }
            gate.x[0] = 0;
            return Ok(());
        }
        c_fn::DISPATCH_GROUP_NOTIFY => {
            let run_now = {
                let mut state = cell.borrow_mut();
                match state.groups.get_mut(&x[0]) {
                    Some(group) if group.count > 0 => {
                        group.pending_blocks.push(x[2]);
                        false
                    }
                    _ => true,
                }
            };
            if run_now {
                run_block(core, x[2])?;
            }
            gate.x[0] = 0;
            return Ok(());
        }
        _ => {}
    }
    let mut state = cell.borrow_mut();
    match index {
        c_fn::NS_STRING_FROM_CLASS => {
            let name = core.name_from_class_struct(x[0]).or_else(|_| {
                core.class_name(x[0])
                    .map(|s| s.to_string())
                    .ok_or(BridgeError::UnknownReceiver(x[0]))
            })?;
            let id = state.foundation.nsstring(&name);
            gate.x[0] = core.object_addr_for("NSString", id.0);
        }
        c_fn::NS_CLASS_FROM_STRING => {
            gate.x[0] = state
                .nsstring_value_of(core, x[0])
                .map(|name| state.ensure_class(core, &name))
                .unwrap_or(0);
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE_SCALE => {
            let (sx, sy) = (
                f64::from_bits(gate.v[0] as u64),
                f64::from_bits(gate.v[1] as u64),
            );
            write_transform(core, x[8], [sx, 0.0, 0.0, sy, 0.0, 0.0]);
            gate.x[0] = x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE_TRANSLATION => {
            let (tx, ty) = (
                f64::from_bits(gate.v[0] as u64),
                f64::from_bits(gate.v[1] as u64),
            );
            write_transform(core, x[8], [1.0, 0.0, 0.0, 1.0, tx, ty]);
            gate.x[0] = x[8];
        }
        c_fn::UI_ACCESSIBILITY_IS_REDUCE_MOTION_ENABLED => {
            gate.x[0] = 0;
        }
        c_fn::ARC4RANDOM_UNIFORM => {
            gate.x[0] = if x[0] == 0 {
                0
            } else {
                core.next_random() % x[0]
            };
        }
        c_fn::DISPATCH_TIME => {
            gate.x[0] = x[0].wrapping_add(x[1]);
        }
        c_fn::DISPATCH_GET_GLOBAL_QUEUE => {
            let identifier = x[0] as i64;
            let addr = match state.queues.get(&identifier) {
                Some(&addr) => addr,
                None => {
                    let addr = core.data_slot(&identifier.to_le_bytes());
                    state.queues.insert(identifier, addr);
                    addr
                }
            };
            gate.x[0] = addr;
        }
        c_fn::DISPATCH_GET_MAIN_QUEUE => {
            gate.x[0] = core.main_queue_addr();
        }
        c_fn::DISPATCH_QUEUE_CREATE => {
            let addr = core.data_alloc(8, 8);
            core.write_u64(addr, addr);
            gate.x[0] = addr;
        }
        c_fn::DISPATCH_GROUP_CREATE => {
            let addr = core.data_alloc(8, 8);
            core.write_u64(addr, addr);
            state.groups.insert(
                addr,
                GroupState {
                    count: 0,
                    pending_blocks: Vec::new(),
                },
            );
            gate.x[0] = addr;
        }
        c_fn::DISPATCH_GROUP_ENTER => {
            if let Some(group) = state.groups.get_mut(&x[0]) {
                group.count += 1;
            }
            gate.x[0] = 0;
        }
        c_fn::DISPATCH_MAIN => {
            // dispatch_main parks the main thread servicing the
            // main queue; with synchronous dispatch there is
            // nothing queued. Record and return.
            state.log_lines.push("dispatch_main: returned (synchronous GCD)".into());
            gate.x[0] = 0;
        }
        c_fn::BLOCK_OBJECT_ASSIGN => {
            let (dst, src, flags) = (x[0], x[1], x[2]);
            const BLOCK_FIELD_IS_BLOCK: u64 = 7;
            const BLOCK_FIELD_IS_WEAK: u64 = 8;
            if flags & BLOCK_FIELD_IS_WEAK != 0 {
                core.weak_init(dst, src);
            } else if flags & 7 == BLOCK_FIELD_IS_BLOCK {
                let copied = core.copy_block(src)?;
                core.write_u64(dst, copied);
            } else {
                core.retain(src);
                core.write_u64(dst, src);
            }
            gate.x[0] = 0;
        }
        c_fn::BLOCK_OBJECT_DISPOSE => {
            const BLOCK_FIELD_IS_WEAK: u64 = 8;
            if x[1] & BLOCK_FIELD_IS_WEAK == 0 {
                core.release(x[0]);
            }
            gate.x[0] = 0;
        }
        c_fn::STACK_CHK_FAIL => {
            return Err(BridgeError::Dispatch(
                "___stack_chk_fail: guest stack canary mismatch".into(),
            ));
        }
        c_fn::UNWIND_RESUME => {
            return Err(BridgeError::Dispatch(
                "_Unwind_Resume: cross-boundary exceptions are not supported".into(),
            ));
        }
        c_fn::OBJC_PERSONALITY_V0 => {
            gate.x[0] = 8; // _URC_CONTINUE_UNWIND
        }
        c_fn::DYLD_STUB_BINDER => {
            return Err(BridgeError::Dispatch(
                "dyld_stub_binder called: lazy binds are bound eagerly".into(),
            ));
        }
        c_fn::NS_LOG => {
            let fmt = state.nsstring_value_of(core, x[0]).unwrap_or_default();
            let mut stack = [0u64; 8];
            for (i, slot) in stack.iter_mut().enumerate() {
                *slot = core.read_u64(gate.sp + (i as u64) * 8).unwrap_or(0);
            }
            let values = parse_format_args(core, &mut state, &fmt, &stack);
            let line = state
                .foundation
                .format_string(&fmt, &values)
                .unwrap_or(fmt);
            state.log_lines.push(line);
            gate.x[0] = 0;
        }
        other => {
            if cg_c_fn(&mut *state, core, other, gate)?
                || cg_c_fn_extra(&mut *state, core, other, gate)?
            {
                return Ok(());
            }
            return Err(BridgeError::Dispatch(format!(
                "unknown C function index {other}"
            )));
        }
    }
    Ok(())
}

fn write_transform(core: &BridgeCore, dest: u64, values: [f64; 6]) {
    let mut bytes = Vec::with_capacity(48);
    for v in values {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let _ = core.write_bytes(dest, &bytes);
}

// --- CoreGraphics and UIGraphics C functions ---

fn gate_double(gate: &DirectGate, index: usize) -> f64 {
    f64::from_bits(gate.v[index] as u64)
}

fn gate_rect(gate: &DirectGate) -> CGRect {
    CGRect::new(
        gate_double(gate, 0) as f32,
        gate_double(gate, 1) as f32,
        gate_double(gate, 2) as f32,
        gate_double(gate, 3) as f32,
    )
}

fn gate_point(gate: &DirectGate) -> coregraphics::CGPoint {
    coregraphics::CGPoint::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32)
}

fn gate_size(gate: &DirectGate) -> coregraphics::CGSize {
    coregraphics::CGSize::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32)
}

fn write_doubles_stret(core: &BridgeCore, gate: &mut DirectGate, values: &[f64]) {
    let mut bytes = Vec::with_capacity(values.len() * 8);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    let _ = core.write_bytes(gate.x[8], &bytes);
    gate.x[0] = gate.x[8];
}

fn read_transform_ptr(core: &BridgeCore, ptr: u64) -> [f64; 6] {
    let bytes = core.read_bytes(ptr, 48).unwrap_or_else(|_| vec![0u8; 48]);
    let mut values = [0.0f64; 6];
    for (index, value) in values.iter_mut().enumerate() {
        *value = f64::from_le_bytes(bytes[index * 8..index * 8 + 8].try_into().unwrap());
    }
    values
}

fn transform_apply(t: [f64; 6], x: f64, y: f64) -> (f64, f64) {
    (t[0] * x + t[2] * y + t[4], t[1] * x + t[3] * y + t[5])
}

/// The color behind a CGColor token (a UIKit color handle).
fn cg_color_of(state: &HleState, token: u64) -> coregraphics::CGColor {
    state
        .uikit
        .resolved_color(token)
        .unwrap_or_else(coregraphics::CGColor::black)
}

/// Apply the token's tracked fill/stroke colors and alpha
/// to its context before a draw operation.
fn cg_apply_colors(state: &mut HleState, token: u64) {
    let (fill, stroke, alpha) = state
        .cg_colors
        .get(&token)
        .copied()
        .unwrap_or((coregraphics::CGColor::black(), coregraphics::CGColor::black(), 1.0));
    if let Some(context) = cg_context_mut(state, token) {
        context.set_fill_color(fill.with_alpha(fill.a * alpha));
        context.set_stroke_color(stroke.with_alpha(stroke.a * alpha));
    }
}

fn cg_set_fill(state: &mut HleState, token: u64, color: coregraphics::CGColor) {
    let entry = state
        .cg_colors
        .entry(token)
        .or_insert((coregraphics::CGColor::black(), coregraphics::CGColor::black(), 1.0));
    entry.0 = color;
    cg_apply_colors(state, token);
}

fn cg_set_stroke(state: &mut HleState, token: u64, color: coregraphics::CGColor) {
    let entry = state
        .cg_colors
        .entry(token)
        .or_insert((coregraphics::CGColor::black(), coregraphics::CGColor::black(), 1.0));
    entry.1 = color;
    cg_apply_colors(state, token);
}

/// Flatten a cubic bezier into line segments on the token's
/// context path and tracked points.
fn cg_curve_to(
    state: &mut HleState,
    token: u64,
    control1: coregraphics::CGPoint,
    control2: coregraphics::CGPoint,
    end: coregraphics::CGPoint,
) {
    let start = state
        .cg_current_point
        .get(&token)
        .copied()
        .unwrap_or(end);
    let steps = 16;
    for step in 1..=steps {
        let t = step as f32 / steps as f32;
        let u = 1.0 - t;
        let x = u * u * u * start.x
            + 3.0 * u * u * t * control1.x
            + 3.0 * u * t * t * control2.x
            + t * t * t * end.x;
        let y = u * u * u * start.y
            + 3.0 * u * u * t * control1.y
            + 3.0 * u * t * t * control2.y
            + t * t * t * end.y;
        cg_line_to(state, token, coregraphics::CGPoint::new(x, y));
    }
}

fn cg_move_to(state: &mut HleState, token: u64, point: coregraphics::CGPoint) {
    if let Some(context) = cg_context_mut(state, token) {
        context.move_to(point);
    }
    state.cg_current_point.insert(token, point);
    state
        .cg_path_points
        .entry(token)
        .or_default()
        .push(vec![point]);
}

fn cg_line_to(state: &mut HleState, token: u64, point: coregraphics::CGPoint) {
    if let Some(context) = cg_context_mut(state, token) {
        context.line_to(point);
    }
    state.cg_current_point.insert(token, point);
    let subpaths = state.cg_path_points.entry(token).or_default();
    if subpaths.is_empty() {
        subpaths.push(vec![point]);
    } else if let Some(last) = subpaths.last_mut() {
        last.push(point);
    }
}

fn cg_close_path(state: &mut HleState, token: u64) {
    if let Some(context) = cg_context_mut(state, token) {
        context.close_path();
    }
    if let Some(subpaths) = state.cg_path_points.get_mut(&token) {
        if let Some(last) = subpaths.last_mut() {
            if let Some(first) = last.first().copied() {
                last.push(first);
                state.cg_current_point.insert(token, first);
            }
        }
    }
}

/// Flatten an arc into the token's path.
fn cg_arc_to(
    state: &mut HleState,
    token: u64,
    center: coregraphics::CGPoint,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    clockwise: bool,
) {
    let mut sweep = end_angle - start_angle;
    if clockwise {
        while sweep > 0.0 {
            sweep -= std::f32::consts::TAU;
        }
    } else {
        while sweep < 0.0 {
            sweep += std::f32::consts::TAU;
        }
    }
    let steps = ((sweep.abs() / (std::f32::consts::PI / 16.0)).ceil() as usize).max(2);
    for step in 0..=steps {
        let angle = start_angle + sweep * (step as f32 / steps as f32);
        let point = coregraphics::CGPoint::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        if step == 0 {
            cg_move_to(state, token, point);
        } else {
            cg_line_to(state, token, point);
        }
    }
}

/// The bounds of the token's tracked path points.
fn cg_path_bounds(state: &HleState, token: u64) -> CGRect {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    if let Some(subpaths) = state.cg_path_points.get(&token) {
        for subpath in subpaths {
            for point in subpath {
                min_x = min_x.min(point.x);
                min_y = min_y.min(point.y);
                max_x = max_x.max(point.x);
                max_y = max_y.max(point.y);
            }
        }
    }
    if min_x.is_infinite() {
        return CGRect::new(0.0, 0.0, 0.0, 0.0);
    }
    CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Whether a point lies inside the token's tracked path
/// (even-odd ray casting over flattened subpaths).
fn cg_path_contains(state: &HleState, token: u64, point: coregraphics::CGPoint) -> bool {
    let Some(subpaths) = state.cg_path_points.get(&token) else {
        return false;
    };
    let mut inside = false;
    for subpath in subpaths {
        for pair in subpath.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if (a.y > point.y) != (b.y > point.y) {
                let x = a.x + (point.y - a.y) * (b.x - a.x) / (b.y - a.y);
                if point.x < x {
                    inside = !inside;
                }
            }
        }
    }
    inside
}

/// Fill the token's current path, honoring a tracked shadow
/// by replaying the flattened path offset underneath.
fn cg_fill_path(state: &mut HleState, token: u64) {
    let shadow = state.cg_shadow.get(&token).copied();
    if let Some((offset, _blur, shadow_color)) = shadow {
        let subpaths = state.cg_path_points.get(&token).cloned().unwrap_or_default();
        if let Some(context) = cg_context_mut(state, token) {
            context.save_state();
            context.translate_ctm(offset.0, offset.1);
            context.set_fill_color(shadow_color);
            for subpath in &subpaths {
                for (index, point) in subpath.iter().enumerate() {
                    if index == 0 {
                        context.move_to(*point);
                    } else {
                        context.line_to(*point);
                    }
                }
            }
            context.fill_path();
            context.restore_state();
        }
        cg_apply_colors(state, token);
        if let Some(context) = cg_context_mut(state, token) {
            for subpath in &subpaths {
                for (index, point) in subpath.iter().enumerate() {
                    if index == 0 {
                        context.move_to(*point);
                    } else {
                        context.line_to(*point);
                    }
                }
            }
            context.fill_path();
        }
    } else if let Some(context) = cg_context_mut(state, token) {
        context.fill_path();
    }
    state.cg_path_points.insert(token, Vec::new());
}

/// Register a CGImage as a UIKit image and return its token.
fn cg_register_image(state: &mut HleState, image: coregraphics::CGImage) -> u64 {
    state.uikit.register_image(uikit::wave2::ImageState {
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
    })
}

/// Handle one CoreGraphics/UIGraphics C function. Returns
/// false when the index is not a graphics function.
fn cg_c_fn(
    state: &mut HleState,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<bool, BridgeError> {
    let x = gate.x;
    macro_rules! done {
        () => {
            return Ok(true)
        };
    }
    match index {
        c_fn::UI_GRAPHICS_BEGIN_IMAGE_CONTEXT => {
            let size = gate_size(gate);
            uikit::wave2::misc::graphics_begin_image(&mut state.uikit, size, false, 1.0);
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_BEGIN_IMAGE_CONTEXT_WITH_OPTIONS => {
            let size = gate_size(gate);
            let opaque = x[0] != 0;
            let scale = gate_double(gate, 2) as f32;
            uikit::wave2::misc::graphics_begin_image(&mut state.uikit, size, opaque, scale);
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_GET_IMAGE_FROM_CURRENT_CONTEXT => {
            let image = uikit::wave2::misc::graphics_snapshot_image(&mut state.uikit);
            gate.x[0] = if image == 0 {
                0
            } else {
                core.object_addr_for("UIImage", image)
            };
        }
        c_fn::UI_GRAPHICS_END_IMAGE_CONTEXT => {
            let _ = uikit::wave2::misc::graphics_end_image(&mut state.uikit);
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_GET_CURRENT_CONTEXT => {
            gate.x[0] = cg_current_token(state);
        }
        c_fn::UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_DATA => {
            let bounds = gate_rect(gate);
            state.pdf_data_target = x[0];
            uikit::wave2::misc::graphics_begin_pdf(
                &mut state.uikit,
                String::new(),
                x[0],
                (bounds.size.width, bounds.size.height),
            );
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_BEGIN_PDF_CONTEXT_TO_FILE => {
            let bounds = gate_rect(gate);
            let path = state.nsstring_value_of(core, x[0]).unwrap_or_default();
            state.pdf_data_target = 0;
            uikit::wave2::misc::graphics_begin_pdf(
                &mut state.uikit,
                path,
                0,
                (bounds.size.width, bounds.size.height),
            );
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_BEGIN_PDF_PAGE => {
            uikit::wave2::misc::graphics_begin_pdf_page(&mut state.uikit, (0.0, 0.0));
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_BEGIN_PDF_PAGE_WITH_INFO => {
            let bounds = gate_rect(gate);
            uikit::wave2::misc::graphics_begin_pdf_page(
                &mut state.uikit,
                (bounds.size.width, bounds.size.height),
            );
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_END_PDF_CONTEXT => {
            let (bytes, to_file) = {
                let to_file = state
                    .uikit
                    .wave2
                    .pdf_stack
                    .last()
                    .map(|pdf| pdf.to_file.clone())
                    .unwrap_or_default();
                (
                    uikit::wave2::misc::pdf_renderer_finish(&mut state.uikit),
                    to_file,
                )
            };
            let data_id = state.foundation.nsdata(&bytes);
            if state.pdf_data_target != 0 {
                if let Some(target_id) = state.foundation_id_of(core, state.pdf_data_target) {
                    let _ = state.foundation.send_message(
                        "NSMutableData",
                        "setData:",
                        target_id,
                        &[FoundationValue::Object(data_id)],
                    );
                }
                state.pdf_data_target = 0;
            } else if !to_file.is_empty() {
                let path_id = state.foundation.nsstring(&to_file);
                let _ = state.foundation.send_message(
                    "NSData",
                    "writeToFile:atomically:",
                    data_id,
                    &[
                        FoundationValue::Object(path_id),
                        FoundationValue::Bool(true),
                    ],
                );
            }
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_GET_PDF_CONTEXT_BOUNDS => {
            let bounds = uikit::wave2::misc::graphics_pdf_bounds(&state.uikit);
            write_doubles_stret(
                core,
                gate,
                &[
                    bounds.origin.x as f64,
                    bounds.origin.y as f64,
                    bounds.size.width as f64,
                    bounds.size.height as f64,
                ],
            );
        }
        c_fn::UI_GRAPHICS_PUSH_CONTEXT => {
            let token = x[0];
            let snapshot = match cg_context_mut(state, token) {
                Some(context) => Some(coregraphics::CGImage::from_context(context)),
                None => None,
            };
            if let Some(image) = snapshot {
                let size = coregraphics::CGSize::new(image.width as f32, image.height as f32);
                uikit::wave2::misc::graphics_begin_image(&mut state.uikit, size, false, 1.0);
                if let Some(context) = state.uikit.wave2.graphics_stack.last_mut() {
                    context.draw_image(&image, CGRect::new(0.0, 0.0, size.width, size.height));
                }
                state.cg_push_stack.push(token);
            }
            gate.x[0] = 0;
        }
        c_fn::UI_GRAPHICS_POP_CONTEXT => {
            if let Some(token) = state.cg_push_stack.pop() {
                if let Some(context) = state.uikit.wave2.graphics_stack.last() {
                    let image = coregraphics::CGImage::from_context(context);
                    if let Some(target) = cg_context_mut(state, token) {
                        let size = coregraphics::CGSize::new(
                            image.width as f32,
                            image.height as f32,
                        );
                        target.draw_image(
                            &image,
                            CGRect::new(0.0, 0.0, size.width, size.height),
                        );
                    }
                }
                let _ = uikit::wave2::misc::graphics_end_image(&mut state.uikit);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_FILL_COLOR_WITH_COLOR => {
            let color = cg_color_of(state, x[1]);
            cg_set_fill(state, x[0], color);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_STROKE_COLOR_WITH_COLOR => {
            let color = cg_color_of(state, x[1]);
            cg_set_stroke(state, x[0], color);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_RGB_FILL_COLOR => {
            cg_set_fill(
                state,
                x[0],
                coregraphics::CGColor::new(
                    gate_double(gate, 0) as f32,
                    gate_double(gate, 1) as f32,
                    gate_double(gate, 2) as f32,
                    gate_double(gate, 3) as f32,
                ),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_RGB_STROKE_COLOR => {
            cg_set_stroke(
                state,
                x[0],
                coregraphics::CGColor::new(
                    gate_double(gate, 0) as f32,
                    gate_double(gate, 1) as f32,
                    gate_double(gate, 2) as f32,
                    gate_double(gate, 3) as f32,
                ),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_GRAY_FILL_COLOR => {
            let gray = gate_double(gate, 0) as f32;
            cg_set_fill(
                state,
                x[0],
                coregraphics::CGColor::new(gray, gray, gray, gate_double(gate, 1) as f32),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_GRAY_STROKE_COLOR => {
            let gray = gate_double(gate, 0) as f32;
            cg_set_stroke(
                state,
                x[0],
                coregraphics::CGColor::new(gray, gray, gray, gate_double(gate, 1) as f32),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_CMYK_FILL_COLOR | c_fn::CG_CONTEXT_SET_CMYK_STROKE_COLOR => {
            let (c, m, y, k, a) = (
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
                gate_double(gate, 4) as f32,
            );
            let color = coregraphics::CGColor::new(
                (1.0 - c) * (1.0 - k),
                (1.0 - m) * (1.0 - k),
                (1.0 - y) * (1.0 - k),
                a,
            );
            if index == c_fn::CG_CONTEXT_SET_CMYK_FILL_COLOR {
                cg_set_fill(state, x[0], color);
            } else {
                cg_set_stroke(state, x[0], color);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_FILL_COLOR | c_fn::CG_CONTEXT_SET_STROKE_COLOR => {
            let space = state.cg_color_space.get(&x[0]).copied().unwrap_or(1);
            let components: Vec<f64> = (0..5)
                .map(|i| {
                    core.read_f64(x[1] + (i as u64) * 8).unwrap_or(0.0)
                })
                .collect();
            let color = match space {
                2 => coregraphics::CGColor::new(
                    components[0] as f32,
                    components[0] as f32,
                    components[0] as f32,
                    components[1] as f32,
                ),
                3 => coregraphics::CGColor::new(
                    ((1.0 - components[0]) * (1.0 - components[3])) as f32,
                    ((1.0 - components[1]) * (1.0 - components[3])) as f32,
                    ((1.0 - components[2]) * (1.0 - components[3])) as f32,
                    components[4] as f32,
                ),
                _ => coregraphics::CGColor::new(
                    components[0] as f32,
                    components[1] as f32,
                    components[2] as f32,
                    components[3] as f32,
                ),
            };
            if index == c_fn::CG_CONTEXT_SET_FILL_COLOR {
                cg_set_fill(state, x[0], color);
            } else {
                cg_set_stroke(state, x[0], color);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_FILL_COLOR_SPACE | c_fn::CG_CONTEXT_SET_STROKE_COLOR_SPACE => {
            state.cg_color_space.insert(x[0], x[1]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_ALPHA => {
            let entry = state.cg_colors.entry(x[0]).or_insert((
                coregraphics::CGColor::black(),
                coregraphics::CGColor::black(),
                1.0,
            ));
            entry.2 = (gate_double(gate, 0) as f32).clamp(0.0, 1.0);
            cg_apply_colors(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_BLEND_MODE => {
            let mode = match x[1] {
                1 => coregraphics::CGBlendMode::Multiply,
                2 => coregraphics::CGBlendMode::Screen,
                3 => coregraphics::CGBlendMode::Overlay,
                _ => coregraphics::CGBlendMode::Normal,
            };
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.set_blend_mode(mode);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_LINE_WIDTH => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.set_line_width(gate_double(gate, 0) as f32);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_SHADOW_WITH_COLOR | c_fn::CG_CONTEXT_SET_SHADOW => {
            let offset = gate_size(gate);
            let blur = gate_double(gate, 2) as f32;
            let color = if index == c_fn::CG_CONTEXT_SET_SHADOW_WITH_COLOR {
                cg_color_of(state, x[1])
            } else {
                coregraphics::CGColor::new(0.0, 0.0, 0.0, 0.33)
            };
            state
                .cg_shadow
                .insert(x[0], ((offset.width, offset.height), blur, color));
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_FILL_RECT => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            let shadow = state.cg_shadow.get(&x[0]).copied();
            if let Some(context) = cg_context_mut(state, x[0]) {
                match shadow {
                    Some((offset, blur, color)) => {
                        context.fill_rect_with_shadow(rect, offset, blur, color)
                    }
                    None => context.fill_rect(rect),
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_STROKE_RECT => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.stroke_rect(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_STROKE_RECT_WITH_WIDTH => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.set_line_width(gate_double(gate, 4) as f32);
                context.stroke_rect(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_FILL_ELLIPSE => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.fill_ellipse(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_STROKE_ELLIPSE => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            let center = coregraphics::CGPoint::new(
                rect.origin.x + rect.size.width / 2.0,
                rect.origin.y + rect.size.height / 2.0,
            );
            let steps = 32;
            for step in 0..=steps {
                let angle = std::f32::consts::TAU * (step as f32 / steps as f32);
                let point = coregraphics::CGPoint::new(
                    center.x + rect.size.width / 2.0 * angle.cos(),
                    center.y + rect.size.height / 2.0 * angle.sin(),
                );
                if step == 0 {
                    cg_move_to(state, x[0], point);
                } else {
                    cg_line_to(state, x[0], point);
                }
            }
            cg_close_path(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.stroke_path();
            }
            state.cg_path_points.insert(x[0], Vec::new());
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_MOVE_TO_POINT => {
            cg_move_to(state, x[0], gate_point(gate));
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_LINE_TO_POINT => {
            cg_line_to(state, x[0], gate_point(gate));
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_CURVE_TO_POINT => {
            cg_curve_to(
                state,
                x[0],
                coregraphics::CGPoint::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32),
                coregraphics::CGPoint::new(gate_double(gate, 2) as f32, gate_double(gate, 3) as f32),
                coregraphics::CGPoint::new(gate_double(gate, 4) as f32, gate_double(gate, 5) as f32),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_QUAD_CURVE_TO_POINT => {
            let control = coregraphics::CGPoint::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
            );
            let end = coregraphics::CGPoint::new(
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            );
            cg_curve_to(state, x[0], control, control, end);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_ARC => {
            cg_arc_to(
                state,
                x[0],
                coregraphics::CGPoint::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32),
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
                gate_double(gate, 4) as f32,
                x[1] != 0,
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_ARC_TO_POINT => {
            let p1 = coregraphics::CGPoint::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
            );
            let p2 = coregraphics::CGPoint::new(
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            );
            let radius = gate_double(gate, 4) as f32;
            let current = state.cg_current_point.get(&x[0]).copied().unwrap_or(p1);
            let v1 = (current.x - p1.x, current.y - p1.y);
            let v2 = (p2.x - p1.x, p2.y - p1.y);
            let len1 = (v1.0 * v1.0 + v1.1 * v1.1).sqrt();
            let len2 = (v2.0 * v2.0 + v2.1 * v2.1).sqrt();
            if len1 > 0.0 && len2 > 0.0 && radius > 0.0 {
                let u1 = (v1.0 / len1, v1.1 / len1);
                let u2 = (v2.0 / len2, v2.1 / len2);
                let cos_angle = (u1.0 * u2.0 + u1.1 * u2.1).clamp(-1.0, 1.0);
                let angle = cos_angle.acos();
                let tangent = radius / (angle / 2.0).tan();
                let t1 = coregraphics::CGPoint::new(p1.x + u1.0 * tangent, p1.y + u1.1 * tangent);
                let t2 = coregraphics::CGPoint::new(p1.x + u2.0 * tangent, p1.y + u2.1 * tangent);
                let bisector = (u1.0 + u2.0, u1.1 + u2.1);
                let bisector_len = (bisector.0 * bisector.0 + bisector.1 * bisector.1).sqrt();
                if bisector_len > 0.0 {
                    let center_distance = radius / (angle / 2.0).sin();
                    let center = coregraphics::CGPoint::new(
                        p1.x + bisector.0 / bisector_len * center_distance,
                        p1.y + bisector.1 / bisector_len * center_distance,
                    );
                    cg_line_to(state, x[0], t1);
                    let start = (t1.y - center.y).atan2(t1.x - center.x);
                    let end = (t2.y - center.y).atan2(t2.x - center.x);
                    let cross = u1.0 * u2.1 - u1.1 * u2.0;
                    cg_arc_to(state, x[0], center, radius, start, end, cross > 0.0);
                } else {
                    cg_line_to(state, x[0], p2);
                }
            } else {
                cg_line_to(state, x[0], p2);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CLOSE_PATH => {
            cg_close_path(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_BEGIN_PATH => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.begin_path();
            }
            state.cg_path_points.insert(x[0], Vec::new());
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_FILL_PATH => {
            cg_apply_colors(state, x[0]);
            cg_fill_path(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_STROKE_PATH => {
            cg_apply_colors(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.stroke_path();
            }
            state.cg_path_points.insert(x[0], Vec::new());
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_DRAW_PATH => {
            cg_apply_colors(state, x[0]);
            match x[1] {
                2 => {
                    if let Some(context) = cg_context_mut(state, x[0]) {
                        context.stroke_path();
                    }
                    state.cg_path_points.insert(x[0], Vec::new());
                }
                3 | 4 => {
                    let subpaths = state.cg_path_points.get(&x[0]).cloned().unwrap_or_default();
                    cg_fill_path(state, x[0]);
                    if let Some(context) = cg_context_mut(state, x[0]) {
                        for subpath in &subpaths {
                            for (index, point) in subpath.iter().enumerate() {
                                if index == 0 {
                                    context.move_to(*point);
                                } else {
                                    context.line_to(*point);
                                }
                            }
                        }
                        context.stroke_path();
                    }
                }
                _ => cg_fill_path(state, x[0]),
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_RECT => {
            let rect = gate_rect(gate);
            cg_move_to(state, x[0], rect.origin);
            cg_line_to(
                state,
                x[0],
                coregraphics::CGPoint::new(rect.origin.x + rect.size.width, rect.origin.y),
            );
            cg_line_to(
                state,
                x[0],
                coregraphics::CGPoint::new(
                    rect.origin.x + rect.size.width,
                    rect.origin.y + rect.size.height,
                ),
            );
            cg_line_to(
                state,
                x[0],
                coregraphics::CGPoint::new(rect.origin.x, rect.origin.y + rect.size.height),
            );
            cg_close_path(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_RECTS => {
            let count = x[2] as usize;
            for index in 0..count.min(1024) {
                let base = x[1] + (index as u64) * 32;
                let read = |offset: u64| core.read_f64(base + offset).unwrap_or(0.0) as f32;
                let rect = CGRect::new(read(0), read(8), read(16), read(24));
                cg_move_to(state, x[0], rect.origin);
                cg_line_to(
                    state,
                    x[0],
                    coregraphics::CGPoint::new(rect.origin.x + rect.size.width, rect.origin.y),
                );
                cg_line_to(
                    state,
                    x[0],
                    coregraphics::CGPoint::new(
                        rect.origin.x + rect.size.width,
                        rect.origin.y + rect.size.height,
                    ),
                );
                cg_line_to(
                    state,
                    x[0],
                    coregraphics::CGPoint::new(rect.origin.x, rect.origin.y + rect.size.height),
                );
                cg_close_path(state, x[0]);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_LINES => {
            let count = x[2] as usize;
            for index in 0..count.min(4096) {
                let base = x[1] + (index as u64) * 16;
                let point = coregraphics::CGPoint::new(
                    core.read_f64(base).unwrap_or(0.0) as f32,
                    core.read_f64(base + 8).unwrap_or(0.0) as f32,
                );
                if index == 0 {
                    cg_move_to(state, x[0], point);
                } else {
                    cg_line_to(state, x[0], point);
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_ELLIPSE => {
            let rect = gate_rect(gate);
            let center = coregraphics::CGPoint::new(
                rect.origin.x + rect.size.width / 2.0,
                rect.origin.y + rect.size.height / 2.0,
            );
            let steps = 32;
            for step in 0..=steps {
                let angle = std::f32::consts::TAU * (step as f32 / steps as f32);
                let point = coregraphics::CGPoint::new(
                    center.x + rect.size.width / 2.0 * angle.cos(),
                    center.y + rect.size.height / 2.0 * angle.sin(),
                );
                if step == 0 {
                    cg_move_to(state, x[0], point);
                } else {
                    cg_line_to(state, x[0], point);
                }
            }
            cg_close_path(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ADD_PATH => {
            let subpaths = state
                .uikit
                .wave2
                .paths
                .get(&x[1])
                .map(|path| path.path.flattened_subpaths())
                .unwrap_or_default();
            for subpath in subpaths {
                for (index, point) in subpath.iter().enumerate() {
                    if index == 0 {
                        cg_move_to(state, x[0], *point);
                    } else {
                        cg_line_to(state, x[0], *point);
                    }
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CLIP => {
            let bounds = cg_path_bounds(state, x[0]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.clip_to_user_rect(bounds);
                context.begin_path();
            }
            state.cg_path_points.insert(x[0], Vec::new());
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CLIP_TO_RECT => {
            let rect = gate_rect(gate);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.clip_to_user_rect(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SAVE_GSTATE => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.save_state();
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_RESTORE_GSTATE => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.restore_state();
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_TRANSLATE_CTM => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.translate_ctm(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SCALE_CTM => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.scale_ctm(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_ROTATE_CTM => {
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.rotate_ctm(gate_double(gate, 0) as f32);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CONCAT_CTM => {
            let t = read_transform_ptr(core, x[1]);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.concat_ctm(coregraphics::CGAffineTransform {
                    a: t[0] as f32,
                    b: t[1] as f32,
                    c: t[2] as f32,
                    d: t[3] as f32,
                    tx: t[4] as f32,
                    ty: t[5] as f32,
                });
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_GET_CTM => {
            let t = cg_context_mut(state, x[0])
                .map(|context| context.ctm())
                .unwrap_or_else(coregraphics::CGAffineTransform::identity);
            write_transform(
                core,
                gate.x[8],
                [t.a as f64, t.b as f64, t.c as f64, t.d as f64, t.tx as f64, t.ty as f64],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_CONTEXT_GET_CLIP_BOUNDING_BOX => {
            let bounds = cg_context_mut(state, x[0])
                .and_then(|context| context.clip_rect())
                .unwrap_or_else(|| CGRect::new(0.0, 0.0, 0.0, 0.0));
            write_doubles_stret(
                core,
                gate,
                &[
                    bounds.origin.x as f64,
                    bounds.origin.y as f64,
                    bounds.size.width as f64,
                    bounds.size.height as f64,
                ],
            );
        }
        c_fn::CG_CONTEXT_DRAW_IMAGE => {
            let rect = gate_rect(gate);
            cg_apply_colors(state, x[0]);
            let image = state
                .uikit
                .wave2
                .images
                .get(&x[1])
                .map(|image| image.image.clone());
            if let (Some(image), Some(context)) = (image, cg_context_mut(state, x[0])) {
                context.draw_image(&image, rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_DRAW_TILED_IMAGE => {
            let rect = gate_rect(gate);
            let image = state
                .uikit
                .wave2
                .images
                .get(&x[1])
                .map(|image| image.image.clone());
            if let (Some(image), Some(context)) = (image, cg_context_mut(state, x[0])) {
                let bounds = CGRect::new(
                    0.0,
                    0.0,
                    context.width as f32,
                    context.height as f32,
                );
                let mut tile_y = bounds.origin.y;
                while tile_y < bounds.origin.y + bounds.size.height {
                    let mut tile_x = bounds.origin.x;
                    while tile_x < bounds.origin.x + bounds.size.width {
                        context.draw_image(
                            &image,
                            CGRect::new(tile_x, tile_y, rect.size.width, rect.size.height),
                        );
                        tile_x += rect.size.width.max(1.0);
                    }
                    tile_y += rect.size.height.max(1.0);
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CLEAR_RECT => {
            let rect = gate_rect(gate);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.set_fill_color(coregraphics::CGColor::clear());
                context.fill_rect(rect);
            }
            cg_apply_colors(state, x[0]);
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_FONT => {
            let entry = state.cg_text.entry(x[0]).or_insert((0, 12.0));
            entry.0 = x[1];
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_FONT_SIZE => {
            let entry = state.cg_text.entry(x[0]).or_insert((0, 12.0));
            entry.1 = gate_double(gate, 0) as f32;
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_SET_TEXT_POSITION => {
            state.cg_text_position.insert(x[0], gate_point(gate));
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_GET_TEXT_POSITION => {
            let point = state
                .cg_text_position
                .get(&x[0])
                .copied()
                .unwrap_or(coregraphics::CGPoint::new(0.0, 0.0));
            write_doubles_stret(core, gate, &[point.x as f64, point.y as f64]);
        }
        c_fn::CG_CONTEXT_SHOW_TEXT_AT_POINT | c_fn::CG_CONTEXT_SHOW_TEXT => {
            let (point, text_ptr, length) = if index == c_fn::CG_CONTEXT_SHOW_TEXT_AT_POINT {
                (gate_point(gate), x[1], x[2] as usize)
            } else {
                (
                    state
                        .cg_text_position
                        .get(&x[0])
                        .copied()
                        .unwrap_or(coregraphics::CGPoint::new(0.0, 0.0)),
                    x[1],
                    x[2] as usize,
                )
            };
            let bytes = core
                .read_bytes(text_ptr, length.min(65536))
                .unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes).to_string();
            let (font_handle, size) = state.cg_text.get(&x[0]).copied().unwrap_or((0, 12.0));
            let font = state
                .uikit
                .fonts
                .get(&font_handle)
                .cloned()
                .unwrap_or_else(|| coregraphics::CGFont::test_font(size))
                .with_size(size);
            let fill = state
                .cg_colors
                .get(&x[0])
                .map(|colors| colors.0)
                .unwrap_or_else(coregraphics::CGColor::black);
            if let Some(context) = cg_context_mut(state, x[0]) {
                context.draw_text(
                    &text,
                    coregraphics::CGPoint::new(point.x, point.y - font.ascent()),
                    &font,
                    fill,
                );
            }
            let advance = font.measure_text(&text);
            state.cg_text_position.insert(
                x[0],
                coregraphics::CGPoint::new(point.x + advance, point.y),
            );
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_GET_PATH_CURRENT_POINT => {
            let point = state
                .cg_current_point
                .get(&x[0])
                .copied()
                .unwrap_or(coregraphics::CGPoint::new(0.0, 0.0));
            write_doubles_stret(core, gate, &[point.x as f64, point.y as f64]);
        }
        c_fn::CG_CONTEXT_IS_PATH_EMPTY => {
            gate.x[0] = u64::from(
                state
                    .cg_path_points
                    .get(&x[0])
                    .map(|subpaths| subpaths.iter().all(|s| s.is_empty()))
                    .unwrap_or(true),
            );
        }
        c_fn::CG_CONTEXT_GET_PATH_BOUNDING_BOX => {
            let bounds = cg_path_bounds(state, x[0]);
            write_doubles_stret(
                core,
                gate,
                &[
                    bounds.origin.x as f64,
                    bounds.origin.y as f64,
                    bounds.size.width as f64,
                    bounds.size.height as f64,
                ],
            );
        }
        c_fn::CG_CONTEXT_PATH_CONTAINS_POINT => {
            let point = gate_point(gate);
            gate.x[0] = u64::from(cg_path_contains(state, x[0], point));
        }
        c_fn::CG_BITMAP_CONTEXT_CREATE => {
            let width = x[1] as usize;
            let height = x[2] as usize;
            match coregraphics::CGContext::new(width.max(1), height.max(1)) {
                Ok(context) => {
                    let token = state.next_cg_token;
                    state.next_cg_token += 1;
                    state.cg_contexts.insert(token, CgContextSlot::Owned(context));
                    gate.x[0] = token;
                }
                Err(_) => gate.x[0] = 0,
            }
        }
        c_fn::CG_BITMAP_CONTEXT_CREATE_IMAGE => {
            cg_sync_bitmap_in(state, core, x[0]);
            let image = cg_context_mut(state, x[0])
                .map(|context| coregraphics::CGImage::from_context(context));
            gate.x[0] = match image {
                Some(image) => cg_register_image(state, image),
                None => 0,
            };
        }
        c_fn::CG_BITMAP_CONTEXT_GET_DATA => {
            gate.x[0] = cg_bitmap_data_ptr(state, core, x[0]);
        }
        c_fn::CG_BITMAP_CONTEXT_GET_WIDTH => {
            gate.x[0] = cg_context_mut(state, x[0])
                .map(|context| context.width as u64)
                .unwrap_or(0);
        }
        c_fn::CG_BITMAP_CONTEXT_GET_HEIGHT => {
            gate.x[0] = cg_context_mut(state, x[0])
                .map(|context| context.height as u64)
                .unwrap_or(0);
        }
        c_fn::CG_BITMAP_CONTEXT_GET_BYTES_PER_ROW => {
            gate.x[0] = cg_context_mut(state, x[0])
                .map(|context| (context.width * 4) as u64)
                .unwrap_or(0);
        }
        c_fn::CG_CONTEXT_RELEASE => {
            if matches!(state.cg_contexts.get(&x[0]), Some(CgContextSlot::Owned(_))) {
                state.cg_contexts.remove(&x[0]);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_RETAIN => {
            gate.x[0] = x[0];
        }
        c_fn::CG_COLOR_CREATE => {
            let space = x[0];
            let components: Vec<f64> = (0..5)
                .map(|i| core.read_f64(x[1] + (i as u64) * 8).unwrap_or(0.0))
                .collect();
            let color = match space {
                2 => coregraphics::CGColor::new(
                    components[0] as f32,
                    components[0] as f32,
                    components[0] as f32,
                    components[1] as f32,
                ),
                3 => coregraphics::CGColor::new(
                    ((1.0 - components[0]) * (1.0 - components[3])) as f32,
                    ((1.0 - components[1]) * (1.0 - components[3])) as f32,
                    ((1.0 - components[2]) * (1.0 - components[3])) as f32,
                    components[4] as f32,
                ),
                _ => coregraphics::CGColor::new(
                    components[0] as f32,
                    components[1] as f32,
                    components[2] as f32,
                    components[3] as f32,
                ),
            };
            gate.x[0] = state.uikit.register_color(color);
        }
        c_fn::CG_COLOR_CREATE_GENERIC_RGB => {
            gate.x[0] = state.uikit.register_color(coregraphics::CGColor::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            ));
        }
        c_fn::CG_COLOR_CREATE_GENERIC_GRAY => {
            let gray = gate_double(gate, 0) as f32;
            gate.x[0] = state.uikit.register_color(coregraphics::CGColor::new(
                gray,
                gray,
                gray,
                gate_double(gate, 1) as f32,
            ));
        }
        c_fn::CG_COLOR_CREATE_GENERIC_CMYK => {
            let (c, m, y, k, a) = (
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
                gate_double(gate, 4) as f32,
            );
            gate.x[0] = state.uikit.register_color(coregraphics::CGColor::new(
                (1.0 - c) * (1.0 - k),
                (1.0 - m) * (1.0 - k),
                (1.0 - y) * (1.0 - k),
                a,
            ));
        }
        c_fn::CG_COLOR_CREATE_COPY => {
            gate.x[0] = x[0];
        }
        c_fn::CG_COLOR_CREATE_COPY_WITH_ALPHA => {
            let color = cg_color_of(state, x[0]).with_alpha(gate_double(gate, 0) as f32);
            gate.x[0] = state.uikit.register_color(color);
        }
        c_fn::CG_COLOR_GET_COMPONENTS => {
            let color = cg_color_of(state, x[0]);
            let ptr = match state.cg_color_components.get(&x[0]) {
                Some(ptr) => *ptr,
                None => {
                    let mut bytes = Vec::new();
                    for value in [color.r, color.g, color.b, color.a] {
                        bytes.extend_from_slice(&(value as f64).to_le_bytes());
                    }
                    let ptr = core.data_slot(&bytes);
                    state.cg_color_components.insert(x[0], ptr);
                    ptr
                }
            };
            gate.x[0] = ptr;
        }
        c_fn::CG_COLOR_GET_NUMBER_OF_COMPONENTS => {
            gate.x[0] = 4;
        }
        c_fn::CG_COLOR_GET_ALPHA => {
            gate.v[0] = (cg_color_of(state, x[0]).a as f64).to_bits() as u128;
            gate.x[0] = 0;
        }
        c_fn::CG_COLOR_EQUAL_TO_COLOR => {
            gate.x[0] = u64::from(cg_color_of(state, x[0]) == cg_color_of(state, x[1]));
        }
        c_fn::CG_COLOR_SPACE_CREATE_DEVICE_RGB => gate.x[0] = 1,
        c_fn::CG_COLOR_SPACE_CREATE_DEVICE_GRAY => gate.x[0] = 2,
        c_fn::CG_COLOR_SPACE_CREATE_DEVICE_CMYK => gate.x[0] = 3,
        c_fn::CG_COLOR_SPACE_GET_MODEL => {
            gate.x[0] = match x[0] {
                2 => 0,
                3 => 2,
                _ => 1,
            };
        }
        c_fn::CG_IMAGE_GET_WIDTH => {
            gate.x[0] = state
                .uikit
                .wave2
                .images
                .get(&x[0])
                .map(|image| image.image.width as u64)
                .unwrap_or(0);
        }
        c_fn::CG_IMAGE_GET_HEIGHT => {
            gate.x[0] = state
                .uikit
                .wave2
                .images
                .get(&x[0])
                .map(|image| image.image.height as u64)
                .unwrap_or(0);
        }
        c_fn::CG_IMAGE_CREATE_WITH_IMAGE_IN_RECT => {
            let rect = gate_rect(gate);
            let cropped = state
                .uikit
                .wave2
                .images
                .get(&x[0])
                .and_then(|image| image.image.cropped(rect).ok());
            gate.x[0] = match cropped {
                Some(image) => cg_register_image(state, image),
                None => 0,
            };
        }
        c_fn::CG_IMAGE_CREATE_COPY => {
            gate.x[0] = x[0];
        }
        c_fn::CG_IMAGE_CREATE_WITH_JPEG_DATA_PROVIDER
        | c_fn::CG_IMAGE_CREATE_WITH_PNG_DATA_PROVIDER => {
            let bytes = state.cg_data_providers.get(&x[0]).cloned().unwrap_or_default();
            gate.x[0] = state
                .uikit
                .image_from_data(&bytes, 1.0)
                .unwrap_or(0);
        }
        c_fn::CG_IMAGE_CREATE => {
            let width = x[0] as usize;
            let height = x[1] as usize;
            let bytes_per_row = x[4] as usize;
            let provider = x[7];
            let raw = state.cg_data_providers.get(&provider).cloned().unwrap_or_default();
            let mut pixels = Vec::with_capacity(width * height * 4);
            for row in 0..height {
                let start = row * bytes_per_row;
                let end = (start + width * 4).min(raw.len());
                if start < raw.len() {
                    pixels.extend_from_slice(&raw[start..end]);
                }
                while pixels.len() < (row + 1) * width * 4 {
                    pixels.push(0);
                }
            }
            gate.x[0] = match coregraphics::CGImage::new(width.max(1), height.max(1), pixels) {
                Ok(image) => cg_register_image(state, image),
                Err(_) => 0,
            };
        }
        c_fn::CG_IMAGE_GET_BITS_PER_COMPONENT => gate.x[0] = 8,
        c_fn::CG_IMAGE_GET_BITS_PER_PIXEL => gate.x[0] = 32,
        c_fn::CG_IMAGE_GET_BYTES_PER_ROW => {
            gate.x[0] = state
                .uikit
                .wave2
                .images
                .get(&x[0])
                .map(|image| (image.image.width * 4) as u64)
                .unwrap_or(0);
        }
        c_fn::CG_IMAGE_GET_COLOR_SPACE => gate.x[0] = 1,
        c_fn::CG_IMAGE_GET_ALPHA_INFO => gate.x[0] = 1,
        c_fn::CG_IMAGE_GET_BITMAP_INFO => gate.x[0] = 0,
        c_fn::CG_DATA_PROVIDER_CREATE_WITH_CF_DATA => {
            let bytes = state
                .foundation_id_of(core, x[0])
                .and_then(|id| state.foundation.nsdata_bytes(id))
                .unwrap_or_default();
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_data_providers.insert(token, bytes);
            gate.x[0] = token;
        }
        c_fn::CG_DATA_PROVIDER_CREATE_WITH_DATA => {
            let bytes = core.read_bytes(x[1], (x[2] as usize).min(1 << 26)).unwrap_or_default();
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_data_providers.insert(token, bytes);
            gate.x[0] = token;
        }
        c_fn::CG_DATA_PROVIDER_CREATE_WITH_URL => {
            let url = state
                .foundation_id_of(core, x[0])
                .and_then(|id| state.foundation.nsurl_absolute_string(id).ok())
                .unwrap_or_default();
            let path = url.strip_prefix("file://").unwrap_or(&url).to_string();
            let path_id = state.foundation.nsstring(&path);
            let bytes = match state.foundation.send_class_message(
                "NSData",
                "dataWithContentsOfFile:",
                &[FoundationValue::Object(path_id)],
            ) {
                Ok(FoundationValue::Object(id)) => {
                    state.foundation.nsdata_bytes(id).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_data_providers.insert(token, bytes);
            gate.x[0] = token;
        }
        c_fn::CG_DATA_PROVIDER_COPY_DATA => {
            let bytes = state.cg_data_providers.get(&x[0]).cloned().unwrap_or_default();
            let id = state.foundation.nsdata(&bytes);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::CG_FONT_CREATE_WITH_FONT_NAME => {
            let name = state.nsstring_value_of(core, x[0]).unwrap_or_default();
            gate.x[0] = state.uikit.register_font(coregraphics::CGFont::styled(
                &name, 12.0, 0.0, false, false, false,
            ));
        }
        c_fn::CG_FONT_CREATE_WITH_DATA_PROVIDER => {
            let bytes = state.cg_data_providers.get(&x[0]).cloned().unwrap_or_default();
            gate.x[0] = match coregraphics::CGFont::from_bytes("Custom", 12.0, &bytes) {
                Ok(font) => state.uikit.register_font(font),
                Err(_) => 0,
            };
        }
        c_fn::CG_FONT_GET_UNITS_PER_EM => {
            gate.x[0] = 1000;
        }
        c_fn::CG_FONT_GET_ASCENT | c_fn::CG_FONT_GET_DESCENT => {
            let font = state.uikit.fonts.get(&x[0]).cloned();
            let value = font
                .map(|font| {
                    let raw = if index == c_fn::CG_FONT_GET_ASCENT {
                        font.ascent()
                    } else {
                        font.descent()
                    };
                    if font.size > 0.0 {
                        (raw / font.size * 1000.0) as i64
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
            gate.x[0] = value as u64;
        }
        c_fn::CG_PATH_CREATE_MUTABLE => {
            gate.x[0] = uikit::wave2::misc::path_new(&mut state.uikit);
        }
        c_fn::CG_PATH_MOVE_TO_POINT => {
            let point = path_transformed_point(core, x[1], gate_point(gate));
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.move_to(point);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_LINE_TO_POINT => {
            let point = path_transformed_point(core, x[1], gate_point(gate));
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.add_line_to(point);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_CURVE_TO_POINT => {
            let c1 = path_transformed_point(
                core,
                x[1],
                coregraphics::CGPoint::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32),
            );
            let c2 = path_transformed_point(
                core,
                x[1],
                coregraphics::CGPoint::new(gate_double(gate, 2) as f32, gate_double(gate, 3) as f32),
            );
            let end = path_transformed_point(
                core,
                x[1],
                coregraphics::CGPoint::new(gate_double(gate, 4) as f32, gate_double(gate, 5) as f32),
            );
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.add_curve_to(c1, c2, end);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_QUAD_CURVE_TO_POINT => {
            let control = path_transformed_point(
                core,
                x[1],
                coregraphics::CGPoint::new(gate_double(gate, 0) as f32, gate_double(gate, 1) as f32),
            );
            let end = path_transformed_point(
                core,
                x[1],
                coregraphics::CGPoint::new(gate_double(gate, 2) as f32, gate_double(gate, 3) as f32),
            );
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.add_quad_curve_to(control, end);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_CLOSE_SUBPATH => {
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.close();
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_RECT => {
            let rect = gate_rect(gate);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.add_rect(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_ELLIPSE => {
            let rect = gate_rect(gate);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                path.path.add_ellipse_in_rect(rect);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_ARC => {
            let center = coregraphics::CGPoint::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
            );
            let radius = gate_double(gate, 2) as f32;
            let start = gate_double(gate, 3) as f32;
            let end = gate_double(gate, 4) as f32;
            let clockwise = x[2] != 0;
            let mut sweep = end - start;
            if clockwise {
                while sweep > 0.0 {
                    sweep -= std::f32::consts::TAU;
                }
            } else {
                while sweep < 0.0 {
                    sweep += std::f32::consts::TAU;
                }
            }
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                let steps = 24;
                for step in 0..=steps {
                    let angle = start + sweep * (step as f32 / steps as f32);
                    let point = coregraphics::CGPoint::new(
                        center.x + radius * angle.cos(),
                        center.y + radius * angle.sin(),
                    );
                    if step == 0 {
                        path.path.move_to(point);
                    } else {
                        path.path.add_line_to(point);
                    }
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_LINES => {
            let count = x[3] as usize;
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                for index in 0..count.min(4096) {
                    let base = x[2] + (index as u64) * 16;
                    let point = coregraphics::CGPoint::new(
                        core.read_f64(base).unwrap_or(0.0) as f32,
                        core.read_f64(base + 8).unwrap_or(0.0) as f32,
                    );
                    if index == 0 {
                        path.path.move_to(point);
                    } else {
                        path.path.add_line_to(point);
                    }
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_CREATE_COPY | c_fn::CG_PATH_CREATE_MUTABLE_COPY => {
            let source = state.uikit.wave2.paths.get(&x[0]).cloned();
            gate.x[0] = match source {
                Some(source) => {
                    let token = uikit::wave2::misc::path_new(&mut state.uikit);
                    state.uikit.wave2.paths.insert(token, source);
                    token
                }
                None => 0,
            };
        }
        c_fn::CG_PATH_IS_EMPTY => {
            gate.x[0] = u64::from(
                state
                    .uikit
                    .wave2
                    .paths
                    .get(&x[0])
                    .map(|path| path.path.flattened_subpaths().iter().all(|s| s.is_empty()))
                    .unwrap_or(true),
            );
        }
        c_fn::CG_PATH_GET_BOUNDING_BOX => {
            let bounds = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .map(|path| {
                    let mut min_x = f32::INFINITY;
                    let mut min_y = f32::INFINITY;
                    let mut max_x = f32::NEG_INFINITY;
                    let mut max_y = f32::NEG_INFINITY;
                    for subpath in path.path.flattened_subpaths() {
                        for point in subpath {
                            min_x = min_x.min(point.x);
                            min_y = min_y.min(point.y);
                            max_x = max_x.max(point.x);
                            max_y = max_y.max(point.y);
                        }
                    }
                    if min_x.is_infinite() {
                        CGRect::new(0.0, 0.0, 0.0, 0.0)
                    } else {
                        CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
                    }
                })
                .unwrap_or_else(|| CGRect::new(0.0, 0.0, 0.0, 0.0));
            write_doubles_stret(
                core,
                gate,
                &[
                    bounds.origin.x as f64,
                    bounds.origin.y as f64,
                    bounds.size.width as f64,
                    bounds.size.height as f64,
                ],
            );
        }
        c_fn::CG_PATH_CONTAINS_POINT => {
            let point = gate_point(gate);
            let inside = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .map(|path| {
                    let mut inside = false;
                    for subpath in path.path.flattened_subpaths() {
                        for pair in subpath.windows(2) {
                            let (a, b) = (pair[0], pair[1]);
                            if (a.y > point.y) != (b.y > point.y) {
                                let px = a.x + (point.y - a.y) * (b.x - a.x) / (b.y - a.y);
                                if point.x < px {
                                    inside = !inside;
                                }
                            }
                        }
                    }
                    inside
                })
                .unwrap_or(false);
            gate.x[0] = u64::from(inside);
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE => {
            write_transform(
                core,
                gate.x[8],
                [
                    gate_double(gate, 0),
                    gate_double(gate, 1),
                    gate_double(gate, 2),
                    gate_double(gate, 3),
                    gate_double(gate, 4),
                    gate_double(gate, 5),
                ],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE_ROTATION => {
            let angle = gate_double(gate, 0);
            write_transform(
                core,
                gate.x[8],
                [angle.cos(), angle.sin(), -angle.sin(), angle.cos(), 0.0, 0.0],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_CONCAT => {
            let t1 = read_transform_ptr(core, x[0]);
            let t2 = read_transform_ptr(core, x[1]);
            write_transform(
                core,
                gate.x[8],
                [
                    t1[0] * t2[0] + t1[1] * t2[2],
                    t1[0] * t2[1] + t1[1] * t2[3],
                    t1[2] * t2[0] + t1[3] * t2[2],
                    t1[2] * t2[1] + t1[3] * t2[3],
                    t1[4] * t2[0] + t1[5] * t2[2] + t2[4],
                    t1[4] * t2[1] + t1[5] * t2[3] + t2[5],
                ],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_INVERT => {
            let t = read_transform_ptr(core, x[0]);
            let det = t[0] * t[3] - t[1] * t[2];
            let inverse = if det == 0.0 {
                t
            } else {
                [
                    t[3] / det,
                    -t[1] / det,
                    -t[2] / det,
                    t[0] / det,
                    (t[2] * t[5] - t[3] * t[4]) / det,
                    (t[1] * t[4] - t[0] * t[5]) / det,
                ]
            };
            write_transform(core, gate.x[8], inverse);
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_IS_IDENTITY => {
            let t = read_transform_ptr(core, x[0]);
            gate.x[0] = u64::from(t == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        }
        c_fn::CG_AFFINE_TRANSFORM_EQUAL => {
            gate.x[0] = u64::from(read_transform_ptr(core, x[0]) == read_transform_ptr(core, x[1]));
        }
        c_fn::CG_POINT_APPLY_AFFINE_TRANSFORM => {
            let t = read_transform_ptr(core, x[0]);
            let (px, py) = transform_apply(t, gate_double(gate, 0), gate_double(gate, 1));
            write_doubles_stret(core, gate, &[px, py]);
        }
        c_fn::CG_SIZE_APPLY_AFFINE_TRANSFORM => {
            let t = read_transform_ptr(core, x[0]);
            let w = gate_double(gate, 0);
            let h = gate_double(gate, 1);
            write_doubles_stret(
                core,
                gate,
                &[
                    (t[0] * w + t[2] * h).abs(),
                    (t[1] * w + t[3] * h).abs(),
                ],
            );
        }
        c_fn::CG_RECT_APPLY_AFFINE_TRANSFORM => {
            let rect = gate_rect(gate);
            let t = read_transform_ptr(core, x[0]);
            let corners = [
                transform_apply(t, rect.origin.x as f64, rect.origin.y as f64),
                transform_apply(
                    t,
                    (rect.origin.x + rect.size.width) as f64,
                    rect.origin.y as f64,
                ),
                transform_apply(
                    t,
                    rect.origin.x as f64,
                    (rect.origin.y + rect.size.height) as f64,
                ),
                transform_apply(
                    t,
                    (rect.origin.x + rect.size.width) as f64,
                    (rect.origin.y + rect.size.height) as f64,
                ),
            ];
            let min_x = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
            let min_y = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
            let max_x = corners.iter().map(|c| c.0).fold(f64::NEG_INFINITY, f64::max);
            let max_y = corners.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max);
            write_doubles_stret(core, gate, &[min_x, min_y, max_x - min_x, max_y - min_y]);
        }
        c_fn::CG_RECT_CONTAINS_POINT => {
            let rect = gate_rect(gate);
            let point = coregraphics::CGPoint::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
            );
            gate.x[0] = u64::from(rect.contains(point));
        }
        c_fn::CG_RECT_INTERSECTS_RECT => {
            let a = gate_rect(gate);
            let b = CGRect::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
                gate_double(gate, 6) as f32,
                gate_double(gate, 7) as f32,
            );
            gate.x[0] = u64::from(a.intersects(&b));
        }
        c_fn::CG_RECT_INTERSECTION => {
            let a = gate_rect(gate);
            let b = CGRect::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
                gate_double(gate, 6) as f32,
                gate_double(gate, 7) as f32,
            );
            let x0 = a.origin.x.max(b.origin.x);
            let y0 = a.origin.y.max(b.origin.y);
            let x1 = (a.origin.x + a.size.width).min(b.origin.x + b.size.width);
            let y1 = (a.origin.y + a.size.height).min(b.origin.y + b.size.height);
            let result = if x1 > x0 && y1 > y0 {
                [x0 as f64, y0 as f64, (x1 - x0) as f64, (y1 - y0) as f64]
            } else {
                [f64::INFINITY, f64::INFINITY, 0.0, 0.0]
            };
            write_doubles_stret(core, gate, &result);
        }
        c_fn::CG_RECT_UNION => {
            let a = gate_rect(gate);
            let b = CGRect::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
                gate_double(gate, 6) as f32,
                gate_double(gate, 7) as f32,
            );
            let x0 = a.origin.x.min(b.origin.x);
            let y0 = a.origin.y.min(b.origin.y);
            let x1 = (a.origin.x + a.size.width).max(b.origin.x + b.size.width);
            let y1 = (a.origin.y + a.size.height).max(b.origin.y + b.size.height);
            write_doubles_stret(
                core,
                gate,
                &[x0 as f64, y0 as f64, (x1 - x0) as f64, (y1 - y0) as f64],
            );
        }
        c_fn::CG_RECT_INSET => {
            let rect = gate_rect(gate);
            let dx = gate_double(gate, 4);
            let dy = gate_double(gate, 5);
            write_doubles_stret(
                core,
                gate,
                &[
                    rect.origin.x as f64 + dx,
                    rect.origin.y as f64 + dy,
                    rect.size.width as f64 - 2.0 * dx,
                    rect.size.height as f64 - 2.0 * dy,
                ],
            );
        }
        c_fn::CG_RECT_OFFSET => {
            let rect = gate_rect(gate);
            write_doubles_stret(
                core,
                gate,
                &[
                    rect.origin.x as f64 + gate_double(gate, 4),
                    rect.origin.y as f64 + gate_double(gate, 5),
                    rect.size.width as f64,
                    rect.size.height as f64,
                ],
            );
        }
        c_fn::CG_RECT_IS_EMPTY => {
            let rect = gate_rect(gate);
            gate.x[0] = u64::from(rect.size.width <= 0.0 || rect.size.height <= 0.0);
        }
        c_fn::CG_RECT_EQUAL_TO_RECT => {
            let a = gate_rect(gate);
            let b = CGRect::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
                gate_double(gate, 6) as f32,
                gate_double(gate, 7) as f32,
            );
            gate.x[0] = u64::from(a == b);
        }
        c_fn::CG_POINT_EQUAL_TO_POINT => {
            gate.x[0] = u64::from(
                gate_double(gate, 0) == gate_double(gate, 2)
                    && gate_double(gate, 1) == gate_double(gate, 3),
            );
        }
        c_fn::CG_SIZE_EQUAL_TO_SIZE => {
            gate.x[0] = u64::from(
                gate_double(gate, 0) == gate_double(gate, 2)
                    && gate_double(gate, 1) == gate_double(gate, 3),
            );
        }
        c_fn::CG_RECT_GET_MIN_X => gate.v[0] = gate_double(gate, 0).to_bits() as u128,
        c_fn::CG_RECT_GET_MIN_Y => gate.v[0] = gate_double(gate, 1).to_bits() as u128,
        c_fn::CG_RECT_GET_MAX_X => {
            gate.v[0] = (gate_double(gate, 0) + gate_double(gate, 2)).to_bits() as u128
        }
        c_fn::CG_RECT_GET_MAX_Y => {
            gate.v[0] = (gate_double(gate, 1) + gate_double(gate, 3)).to_bits() as u128
        }
        c_fn::CG_RECT_GET_MID_X => {
            gate.v[0] = (gate_double(gate, 0) + gate_double(gate, 2) / 2.0).to_bits() as u128
        }
        c_fn::CG_RECT_GET_MID_Y => {
            gate.v[0] = (gate_double(gate, 1) + gate_double(gate, 3) / 2.0).to_bits() as u128
        }
        c_fn::CG_RECT_GET_WIDTH => gate.v[0] = gate_double(gate, 2).to_bits() as u128,
        c_fn::CG_RECT_GET_HEIGHT => gate.v[0] = gate_double(gate, 3).to_bits() as u128,
        c_fn::NS_STRING_FROM_CG_POINT => {
            let text = format!("{{{}, {}}}", gate_double(gate, 0), gate_double(gate, 1));
            let id = state.foundation.nsstring(&text);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::NS_STRING_FROM_CG_SIZE => {
            let text = format!("{{{}, {}}}", gate_double(gate, 0), gate_double(gate, 1));
            let id = state.foundation.nsstring(&text);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::NS_STRING_FROM_CG_RECT => {
            let text = format!(
                "{{{{{}, {}}}, {{{}, {}}}}}",
                gate_double(gate, 0),
                gate_double(gate, 1),
                gate_double(gate, 2),
                gate_double(gate, 3)
            );
            let id = state.foundation.nsstring(&text);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::NS_STRING_FROM_CG_AFFINE_TRANSFORM => {
            let t = read_transform_ptr(core, x[0]);
            let text = format!(
                "[{}, {}, {}, {}, {}, {}]",
                t[0], t[1], t[2], t[3], t[4], t[5]
            );
            let id = state.foundation.nsstring(&text);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::NS_STRING_FROM_UI_EDGE_INSETS => {
            let text = format!(
                "{{{}, {}, {}, {}}}",
                gate_double(gate, 0),
                gate_double(gate, 1),
                gate_double(gate, 2),
                gate_double(gate, 3)
            );
            let id = state.foundation.nsstring(&text);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::CG_POINT_FROM_STRING => {
            let values = string_numbers(state, core, x[0]);
            write_doubles_stret(core, gate, &[values[0], values[1]]);
        }
        c_fn::CG_SIZE_FROM_STRING => {
            let values = string_numbers(state, core, x[0]);
            write_doubles_stret(core, gate, &[values[0], values[1]]);
        }
        c_fn::CG_RECT_FROM_STRING => {
            let values = string_numbers(state, core, x[0]);
            write_doubles_stret(core, gate, &values[..4]);
        }
        c_fn::CG_AFFINE_TRANSFORM_FROM_STRING => {
            let values = string_numbers(state, core, x[0]);
            write_transform(core, gate.x[8], values[..6].try_into().unwrap());
            gate.x[0] = gate.x[8];
        }
        c_fn::UI_EDGE_INSETS_FROM_STRING => {
            let values = string_numbers(state, core, x[0]);
            write_doubles_stret(core, gate, &values[..4]);
        }
        c_fn::UI_EDGE_INSETS_INSET_RECT => {
            let rect = gate_rect(gate);
            let (top, left, bottom, right) = (
                gate_double(gate, 4),
                gate_double(gate, 5),
                gate_double(gate, 6),
                gate_double(gate, 7),
            );
            write_doubles_stret(
                core,
                gate,
                &[
                    rect.origin.x as f64 + left,
                    rect.origin.y as f64 + top,
                    rect.size.width as f64 - left - right,
                    rect.size.height as f64 - top - bottom,
                ],
            );
        }
        c_fn::UI_EDGE_INSETS_EQUAL => {
            gate.x[0] = u64::from(
                gate_double(gate, 0) == gate_double(gate, 4)
                    && gate_double(gate, 1) == gate_double(gate, 5)
                    && gate_double(gate, 2) == gate_double(gate, 6)
                    && gate_double(gate, 3) == gate_double(gate, 7),
            );
        }
        c_fn::UI_ACCESSIBILITY_POST_NOTIFICATION => {
            let text = state.nsstring_value_of(core, x[1]).unwrap_or_default();
            if !text.is_empty() {
                state.uikit.announcements.push(text);
            }
            gate.x[0] = 0;
        }
        c_fn::UI_ACCESSIBILITY_IS_ENABLED..=c_fn::UI_ACCESSIBILITY_IS_ENABLED_19 => {
            let settings = &state.uikit.wave2.accessibility_settings;
            gate.x[0] = u64::from(match index - c_fn::UI_ACCESSIBILITY_IS_ENABLED {
                0 => settings.voice_over,
                1 => settings.bold_text,
                2 => settings.darker_colors,
                3 => settings.grayscale,
                4 => settings.invert_colors,
                5 => settings.reduce_motion,
                6 => settings.reduce_transparency,
                7 => settings.button_shapes,
                8 => settings.differentiate_without_color,
                9 => settings.shake_to_undo,
                10 => settings.closed_captioning,
                11 => settings.mono_audio,
                12 => settings.speak_screen,
                13 => settings.speak_selection,
                14 => settings.assistive_touch,
                15 => settings.guided_access,
                16 => settings.switch_control,
                17 => settings.on_off_labels,
                18 => settings.video_autoplay,
                19 => settings.prefers_cross_fade,
                _ => false,
            });
        }
        c_fn::CG_NOOP => {
            gate.x[0] = 0;
        }
        _ => return Ok(false),
    }
    done!()
}

/// Numbers scanned from a geometry string ("{{1, 2}, {3, 4}}").
fn string_numbers(state: &mut HleState, core: &mut BridgeCore, addr: u64) -> [f64; 6] {
    let text = state.nsstring_value_of(core, addr).unwrap_or_default();
    let mut values = [0.0f64; 6];
    let mut index = 0;
    let mut current = String::new();
    let mut in_number = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() || ch == '.' || (ch == '-' && !in_number) {
            current.push(ch);
            in_number = true;
        } else if in_number {
            if index < 6 {
                values[index] = current.parse().unwrap_or(0.0);
                index += 1;
            }
            current.clear();
            in_number = false;
        }
    }
    if in_number && index < 6 {
        values[index] = current.parse().unwrap_or(0.0);
    }
    values
}

/// Apply an optional CGPath transform pointer to a point.
fn path_transformed_point(
    core: &BridgeCore,
    transform_ptr: u64,
    point: coregraphics::CGPoint,
) -> coregraphics::CGPoint {
    if transform_ptr == 0 {
        return point;
    }
    let t = read_transform_ptr(core, transform_ptr);
    let (x, y) = transform_apply(t, point.x as f64, point.y as f64);
    coregraphics::CGPoint::new(x as f32, y as f32)
}

/// The guest pixel buffer for a bitmap context, allocated
/// and filled from the context on first use.
fn cg_bitmap_data_ptr(state: &mut HleState, core: &mut BridgeCore, token: u64) -> u64 {
    let pixels = match cg_context_mut(state, token) {
        Some(context) => context.rgba_pixels().to_vec(),
        None => return 0,
    };
    match state.cg_bitmap_data.get(&token) {
        Some(ptr) => {
            let _ = core.write_bytes(*ptr, &pixels);
            *ptr
        }
        None => {
            let ptr = core.data_slot(&pixels);
            state.cg_bitmap_data.insert(token, ptr);
            ptr
        }
    }
}

/// Pull guest-written bitmap pixels back into the context.
fn cg_sync_bitmap_in(state: &mut HleState, core: &mut BridgeCore, token: u64) {
    let Some(ptr) = state.cg_bitmap_data.get(&token).copied() else {
        return;
    };
    let (width, height) = match cg_context_mut(state, token) {
        Some(context) => (context.width, context.height),
        None => return,
    };
    let Ok(bytes) = core.read_bytes(ptr, width * height * 4) else {
        return;
    };
    if let Some(context) = cg_context_mut(state, token) {
        for y in 0..height {
            for x in 0..width {
                let offset = (y * width + x) * 4;
                context.set_pixel(
                    x,
                    y,
                    coregraphics::CGColor::new(
                        bytes[offset] as f32 / 255.0,
                        bytes[offset + 1] as f32 / 255.0,
                        bytes[offset + 2] as f32 / 255.0,
                        bytes[offset + 3] as f32 / 255.0,
                    ),
                );
            }
        }
    }
}

/// Rounded-rect path points (flattened corners).
fn rounded_rect_points(rect: CGRect, corner_w: f32, corner_h: f32) -> Vec<coregraphics::CGPoint> {
    let rx = corner_w.min(rect.size.width / 2.0).max(0.0);
    let ry = corner_h.min(rect.size.height / 2.0).max(0.0);
    let (x, y, w, h) = (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height);
    let mut points = Vec::new();
    let corners = [
        (x + w - rx, y + ry, -std::f32::consts::FRAC_PI_2, 0.0),
        (x + w - rx, y + h - ry, 0.0, std::f32::consts::FRAC_PI_2),
        (x + rx, y + h - ry, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (x + rx, y + ry, std::f32::consts::PI, 3.0 * std::f32::consts::FRAC_PI_2),
    ];
    for (cx, cy, start, end) in corners {
        for step in 0..=6 {
            let angle = start + (end - start) * (step as f32 / 6.0);
            points.push(coregraphics::CGPoint::new(
                cx + rx * angle.cos(),
                cy + ry * angle.sin(),
            ));
        }
    }
    points
}

/// The second half of the graphics C functions (paths,
/// gradients, conversions, type ids).
fn cg_c_fn_extra(
    state: &mut HleState,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<bool, BridgeError> {
    let x = gate.x;
    match index {
        c_fn::CG_CONTEXT_GET_TEXT_MATRIX => {
            write_transform(core, gate.x[8], [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_COLOR_CREATE_WITH_PATTERN => {
            gate.x[0] = state.uikit.register_color(coregraphics::CGColor::clear());
        }
        c_fn::CG_PDF_CONTEXT_CREATE_WITH_URL => {
            let url = state
                .foundation_id_of(core, x[0])
                .and_then(|id| state.foundation.nsurl_absolute_string(id).ok())
                .unwrap_or_default();
            let path = url.strip_prefix("file://").unwrap_or(&url).to_string();
            let bounds = if x[1] != 0 {
                let read = |offset: u64| core.read_f64(x[1] + offset).unwrap_or(0.0) as f32;
                (read(16), read(24))
            } else {
                (612.0, 792.0)
            };
            uikit::wave2::misc::graphics_begin_pdf(&mut state.uikit, path, 0, bounds);
            gate.x[0] = cg_current_token(state);
        }
        c_fn::CG_CONTEXT_COPY_PATH => {
            let subpaths = state.cg_path_points.get(&x[0]).cloned().unwrap_or_default();
            let token = uikit::wave2::misc::path_new(&mut state.uikit);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&token) {
                for subpath in &subpaths {
                    for (i, point) in subpath.iter().enumerate() {
                        if i == 0 {
                            path.path.move_to(*point);
                        } else {
                            path.path.add_line_to(*point);
                        }
                    }
                }
            }
            gate.x[0] = token;
        }
        c_fn::CG_PATH_CREATE_WITH_RECT => {
            let rect = gate_rect(gate);
            let token = uikit::wave2::misc::path_new(&mut state.uikit);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&token) {
                path.path.add_rect(rect);
            }
            gate.x[0] = token;
        }
        c_fn::CG_PATH_CREATE_WITH_ELLIPSE => {
            let rect = gate_rect(gate);
            let token = uikit::wave2::misc::path_new(&mut state.uikit);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&token) {
                path.path.add_ellipse_in_rect(rect);
            }
            gate.x[0] = token;
        }
        c_fn::CG_PATH_CREATE_WITH_ROUNDED_RECT => {
            let rect = gate_rect(gate);
            let points = rounded_rect_points(
                rect,
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
            );
            let token = uikit::wave2::misc::path_new(&mut state.uikit);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&token) {
                for (i, point) in points.iter().enumerate() {
                    if i == 0 {
                        path.path.move_to(*point);
                    } else {
                        path.path.add_line_to(*point);
                    }
                }
                path.path.close();
            }
            gate.x[0] = token;
        }
        c_fn::CG_PATH_ADD_ROUNDED_RECT => {
            let rect = gate_rect(gate);
            let points = rounded_rect_points(
                rect,
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
            );
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                for (i, point) in points.iter().enumerate() {
                    if i == 0 {
                        path.path.move_to(*point);
                    } else {
                        path.path.add_line_to(*point);
                    }
                }
                path.path.close();
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_ARC_TO_POINT => {
            let p1 = coregraphics::CGPoint::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
            );
            let p2 = coregraphics::CGPoint::new(
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            );
            let radius = gate_double(gate, 4) as f32;
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                let current = path
                    .path
                    .flattened_subpaths()
                    .last()
                    .and_then(|s| s.last().copied())
                    .unwrap_or(p1);
                let v1 = (current.x - p1.x, current.y - p1.y);
                let v2 = (p2.x - p1.x, p2.y - p1.y);
                let len1 = (v1.0 * v1.0 + v1.1 * v1.1).sqrt();
                let len2 = (v2.0 * v2.0 + v2.1 * v2.1).sqrt();
                if len1 > 0.0 && len2 > 0.0 && radius > 0.0 {
                    let u1 = (v1.0 / len1, v1.1 / len1);
                    let u2 = (v2.0 / len2, v2.1 / len2);
                    let angle = (u1.0 * u2.0 + u1.1 * u2.1).clamp(-1.0, 1.0).acos();
                    let tangent = radius / (angle / 2.0).tan();
                    let t1 = coregraphics::CGPoint::new(p1.x + u1.0 * tangent, p1.y + u1.1 * tangent);
                    let t2 = coregraphics::CGPoint::new(p1.x + u2.0 * tangent, p1.y + u2.1 * tangent);
                    let bisector = (u1.0 + u2.0, u1.1 + u2.1);
                    let bisector_len = (bisector.0 * bisector.0 + bisector.1 * bisector.1).sqrt();
                    if bisector_len > 0.0 {
                        let center_distance = radius / (angle / 2.0).sin();
                        let center = coregraphics::CGPoint::new(
                            p1.x + bisector.0 / bisector_len * center_distance,
                            p1.y + bisector.1 / bisector_len * center_distance,
                        );
                        path.path.add_line_to(t1);
                        let start = (t1.y - center.y).atan2(t1.x - center.x);
                        let end = (t2.y - center.y).atan2(t2.x - center.x);
                        let cross = u1.0 * u2.1 - u1.1 * u2.0;
                        let mut sweep = end - start;
                        if cross > 0.0 {
                            while sweep > 0.0 {
                                sweep -= std::f32::consts::TAU;
                            }
                        } else {
                            while sweep < 0.0 {
                                sweep += std::f32::consts::TAU;
                            }
                        }
                        for step in 1..=12 {
                            let a = start + sweep * (step as f32 / 12.0);
                            path.path.add_line_to(coregraphics::CGPoint::new(
                                center.x + radius * a.cos(),
                                center.y + radius * a.sin(),
                            ));
                        }
                    } else {
                        path.path.add_line_to(p2);
                    }
                } else {
                    path.path.add_line_to(p2);
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_RECTS => {
            let count = x[3] as usize;
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                for index in 0..count.min(1024) {
                    let base = x[2] + (index as u64) * 32;
                    let read = |offset: u64| core.read_f64(base + offset).unwrap_or(0.0) as f32;
                    path.path.add_rect(CGRect::new(read(0), read(8), read(16), read(24)));
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_ADD_PATH => {
            let subpaths = state
                .uikit
                .wave2
                .paths
                .get(&x[2])
                .map(|path| path.path.flattened_subpaths())
                .unwrap_or_default();
            if let Some(path) = state.uikit.wave2.paths.get_mut(&x[0]) {
                for subpath in subpaths {
                    for (i, point) in subpath.iter().enumerate() {
                        if i == 0 {
                            path.path.move_to(*point);
                        } else {
                            path.path.add_line_to(*point);
                        }
                    }
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_GET_CURRENT_POINT => {
            let point = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .and_then(|path| {
                    path.path
                        .flattened_subpaths()
                        .last()
                        .and_then(|s| s.last().copied())
                })
                .unwrap_or(coregraphics::CGPoint::new(0.0, 0.0));
            write_doubles_stret(core, gate, &[point.x as f64, point.y as f64]);
        }
        c_fn::CG_PATH_EQUAL_TO_PATH => {
            let a = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .map(|p| p.path.flattened_subpaths());
            let b = state
                .uikit
                .wave2
                .paths
                .get(&x[1])
                .map(|p| p.path.flattened_subpaths());
            gate.x[0] = u64::from(a.is_some() && a == b);
        }
        c_fn::CG_CONTEXT_SELECT_FONT => {
            let name = core.read_cstr(x[1]).unwrap_or_default();
            let size = gate_double(gate, 0) as f32;
            let handle = state.uikit.register_font(coregraphics::CGFont::styled(
                &name, size, 0.0, false, false, false,
            ));
            state.cg_text.insert(x[0], (handle, size));
            gate.x[0] = 0;
        }
        c_fn::CG_GRADIENT_CREATE_WITH_COLOR_COMPONENTS => {
            let count = x[3] as usize;
            let mut stops = Vec::new();
            for index in 0..count.min(64) {
                let base = x[1] + (index as u64) * 32;
                let read = |offset: u64| core.read_f64(base + offset).unwrap_or(0.0) as f32;
                let location = if x[2] != 0 {
                    core.read_f64(x[2] + (index as u64) * 8).unwrap_or(0.0) as f32
                } else if count > 1 {
                    index as f32 / (count - 1) as f32
                } else {
                    0.0
                };
                stops.push((
                    location,
                    coregraphics::CGColor::new(read(0), read(8), read(16), read(24)),
                ));
            }
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_gradients.insert(token, stops);
            gate.x[0] = token;
        }
        c_fn::CG_GRADIENT_CREATE_WITH_COLORS => {
            let mut stops = Vec::new();
            if let Some(array_id) = state.foundation_id_of(core, x[1]) {
                let count = state.foundation.nsarray_count(array_id).unwrap_or(0);
                for index in 0..count.min(64) {
                    let location = if x[2] != 0 {
                        core.read_f64(x[2] + (index as u64) * 8).unwrap_or(0.0) as f32
                    } else if count > 1 {
                        index as f32 / (count - 1) as f32
                    } else {
                        0.0
                    };
                    let color = state
                        .foundation
                        .nsarray_object_at(array_id, index)
                        .ok()
                        .and_then(|element| state.foundation.external_addr(element))
                        .map(|addr| cg_color_of(state, addr))
                        .unwrap_or_else(coregraphics::CGColor::black);
                    stops.push((location, color));
                }
            }
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_gradients.insert(token, stops);
            gate.x[0] = token;
        }
        c_fn::CG_CONTEXT_DRAW_LINEAR_GRADIENT => {
            let start = coregraphics::CGPoint::new(
                gate_double(gate, 0) as f32,
                gate_double(gate, 1) as f32,
            );
            let end = coregraphics::CGPoint::new(
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            );
            let stops = state.cg_gradients.get(&x[1]).cloned().unwrap_or_default();
            if let Ok(gradient) = coregraphics::CGGradient::new(stops) {
                if let Some(context) = cg_context_mut(state, x[0]) {
                    let bounds = context.clip_rect().unwrap_or_else(|| {
                        CGRect::new(0.0, 0.0, context.width as f32, context.height as f32)
                    });
                    let horizontal = (end.x - start.x).abs() >= (end.y - start.y).abs();
                    context.fill_linear_gradient(bounds, &gradient, horizontal);
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_DRAW_RADIAL_GRADIENT => {
            let center = coregraphics::CGPoint::new(
                gate_double(gate, 2) as f32,
                gate_double(gate, 3) as f32,
            );
            let end_radius = gate_double(gate, 5) as f32;
            let stops = state.cg_gradients.get(&x[1]).cloned().unwrap_or_default();
            if !stops.is_empty() {
                let steps = 24;
                for step in (0..steps).rev() {
                    let t = step as f32 / steps as f32;
                    let color = gradient_color_at(&stops, t);
                    let radius = end_radius * (step as f32 + 1.0) / steps as f32;
                    if let Some(context) = cg_context_mut(state, x[0]) {
                        context.set_fill_color(color);
                        context.fill_ellipse(CGRect::new(
                            center.x - radius,
                            center.y - radius,
                            radius * 2.0,
                            radius * 2.0,
                        ));
                    }
                }
                cg_apply_colors(state, x[0]);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CONVERT_POINT_TO_DEVICE => {
            let point = gate_point(gate);
            let converted = cg_context_mut(state, x[0])
                .map(|context| context.ctm().apply(point))
                .unwrap_or(point);
            write_doubles_stret(core, gate, &[converted.x as f64, converted.y as f64]);
        }
        c_fn::CG_CONTEXT_CONVERT_POINT_TO_USER => {
            let point = gate_point(gate);
            let converted = cg_context_mut(state, x[0])
                .map(|context| {
                    let t = context.ctm();
                    let det = t.a * t.d - t.b * t.c;
                    if det == 0.0 {
                        point
                    } else {
                        coregraphics::CGPoint::new(
                            (t.d * (point.x - t.tx) - t.c * (point.y - t.ty)) / det,
                            (-t.b * (point.x - t.tx) + t.a * (point.y - t.ty)) / det,
                        )
                    }
                })
                .unwrap_or(point);
            write_doubles_stret(core, gate, &[converted.x as f64, converted.y as f64]);
        }
        c_fn::CG_CONTEXT_CONVERT_SIZE_TO_DEVICE => {
            let size = gate_size(gate);
            let converted = cg_context_mut(state, x[0])
                .map(|context| {
                    let t = context.ctm();
                    coregraphics::CGSize::new(
                        (t.a * size.width + t.c * size.height).abs(),
                        (t.b * size.width + t.d * size.height).abs(),
                    )
                })
                .unwrap_or(size);
            write_doubles_stret(core, gate, &[converted.width as f64, converted.height as f64]);
        }
        c_fn::CG_CONTEXT_CONVERT_SIZE_TO_USER => {
            let size = gate_size(gate);
            let converted = cg_context_mut(state, x[0])
                .map(|context| {
                    let t = context.ctm();
                    let det = t.a * t.d - t.b * t.c;
                    if det == 0.0 {
                        size
                    } else {
                        coregraphics::CGSize::new(
                            ((t.d * size.width - t.c * size.height) / det).abs(),
                            ((-t.b * size.width + t.a * size.height) / det).abs(),
                        )
                    }
                })
                .unwrap_or(size);
            write_doubles_stret(core, gate, &[converted.width as f64, converted.height as f64]);
        }
        c_fn::CG_CONTEXT_CONVERT_RECT_TO_DEVICE | c_fn::CG_CONTEXT_CONVERT_RECT_TO_USER => {
            let rect = gate_rect(gate);
            let converted = cg_context_mut(state, x[0])
                .map(|context| {
                    let t = context.ctm();
                    let transform = if index == c_fn::CG_CONTEXT_CONVERT_RECT_TO_DEVICE {
                        [t.a as f64, t.b as f64, t.c as f64, t.d as f64, t.tx as f64, t.ty as f64]
                    } else {
                        let det = (t.a * t.d - t.b * t.c) as f64;
                        if det == 0.0 {
                            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
                        } else {
                            [
                                t.d as f64 / det,
                                -t.b as f64 / det,
                                -t.c as f64 / det,
                                t.a as f64 / det,
                                (t.c * t.ty - t.d * t.tx) as f64 / det,
                                (t.b * t.tx - t.a * t.ty) as f64 / det,
                            ]
                        }
                    };
                    let corners = [
                        transform_apply(transform, rect.origin.x as f64, rect.origin.y as f64),
                        transform_apply(
                            transform,
                            (rect.origin.x + rect.size.width) as f64,
                            rect.origin.y as f64,
                        ),
                        transform_apply(
                            transform,
                            rect.origin.x as f64,
                            (rect.origin.y + rect.size.height) as f64,
                        ),
                        transform_apply(
                            transform,
                            (rect.origin.x + rect.size.width) as f64,
                            (rect.origin.y + rect.size.height) as f64,
                        ),
                    ];
                    let min_x = corners.iter().map(|c| c.0).fold(f64::INFINITY, f64::min);
                    let min_y = corners.iter().map(|c| c.1).fold(f64::INFINITY, f64::min);
                    let max_x = corners.iter().map(|c| c.0).fold(f64::NEG_INFINITY, f64::max);
                    let max_y = corners.iter().map(|c| c.1).fold(f64::NEG_INFINITY, f64::max);
                    [min_x, min_y, max_x - min_x, max_y - min_y]
                })
                .unwrap_or([
                    rect.origin.x as f64,
                    rect.origin.y as f64,
                    rect.size.width as f64,
                    rect.size.height as f64,
                ]);
            write_doubles_stret(core, gate, &converted);
        }
        c_fn::CG_CONTEXT_STROKE_LINE_SEGMENTS => {
            cg_apply_colors(state, x[0]);
            let count = x[2] as usize;
            if let Some(context) = cg_context_mut(state, x[0]) {
                for pair in 0..count / 2 {
                    let read = |offset: u64| core.read_f64(x[1] + offset).unwrap_or(0.0) as f32;
                    let base = (pair as u64) * 32;
                    context.stroke_line(
                        coregraphics::CGPoint::new(read(base), read(base + 8)),
                        coregraphics::CGPoint::new(read(base + 16), read(base + 24)),
                    );
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_FILL_RECTS => {
            cg_apply_colors(state, x[0]);
            let count = x[2] as usize;
            if let Some(context) = cg_context_mut(state, x[0]) {
                for index in 0..count.min(1024) {
                    let base = x[1] + (index as u64) * 32;
                    let read = |offset: u64| core.read_f64(base + offset).unwrap_or(0.0) as f32;
                    context.fill_rect(CGRect::new(read(0), read(8), read(16), read(24)));
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_CONTEXT_CLIP_TO_RECTS => {
            let count = x[2] as usize;
            let mut union: Option<CGRect> = None;
            for index in 0..count.min(1024) {
                let base = x[1] + (index as u64) * 32;
                let read = |offset: u64| core.read_f64(base + offset).unwrap_or(0.0) as f32;
                let rect = CGRect::new(read(0), read(8), read(16), read(24));
                union = Some(match union {
                    None => rect,
                    Some(existing) => {
                        let x0 = existing.origin.x.min(rect.origin.x);
                        let y0 = existing.origin.y.min(rect.origin.y);
                        let x1 = (existing.origin.x + existing.size.width)
                            .max(rect.origin.x + rect.size.width);
                        let y1 = (existing.origin.y + existing.size.height)
                            .max(rect.origin.y + rect.size.height);
                        CGRect::new(x0, y0, x1 - x0, y1 - y0)
                    }
                });
            }
            if let (Some(union), Some(context)) = (union, cg_context_mut(state, x[0])) {
                context.clip_to_user_rect(union);
            }
            gate.x[0] = 0;
        }
        c_fn::CG_GET_TYPE_ID => {
            gate.x[0] = 1;
        }
        c_fn::CG_COLOR_SPACE_GET_NUMBER_OF_COMPONENTS => {
            gate.x[0] = match x[0] {
                2 => 1,
                3 => 4,
                _ => 3,
            };
        }
        c_fn::CG_COLOR_SPACE_COPY_NAME => {
            let id = state.foundation.nsstring("kCGColorSpaceSRGB");
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::CG_FONT_COPY_NAME => {
            let name = state
                .uikit
                .fonts
                .get(&x[0])
                .map(|font| font.name.clone())
                .unwrap_or_default();
            let id = state.foundation.nsstring(&name);
            gate.x[0] = state.addr_of(core, id);
        }
        c_fn::CG_FONT_GET_CAP_HEIGHT => {
            gate.x[0] = state
                .uikit
                .fonts
                .get(&x[0])
                .map(|font| {
                    if font.size > 0.0 {
                        (font.cap_height() / font.size * 1000.0) as i64 as u64
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
        }
        c_fn::CG_FONT_GET_X_HEIGHT => {
            gate.x[0] = state
                .uikit
                .fonts
                .get(&x[0])
                .map(|font| {
                    if font.size > 0.0 {
                        (font.x_height() / font.size * 1000.0) as i64 as u64
                    } else {
                        0
                    }
                })
                .unwrap_or(0);
        }
        c_fn::CG_FONT_GET_GLYPH_COUNT => {
            gate.x[0] = 1024;
        }
        c_fn::CG_PATH_APPLY => {
            let subpaths = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .map(|path| path.path.flattened_subpaths())
                .unwrap_or_default();
            let applier = x[2];
            let info = x[1];
            if applier != 0 {
                for subpath in &subpaths {
                    for (i, point) in subpath.iter().enumerate() {
                        let element_type: u32 = if i == 0 { 0 } else { 1 };
                        let points_slot = core.data_slot(&[
                            point.x.to_le_bytes(),
                            point.y.to_le_bytes(),
                        ].concat());
                        let mut element = Vec::new();
                        element.extend_from_slice(&element_type.to_le_bytes());
                        element.extend_from_slice(&0u32.to_le_bytes());
                        element.extend_from_slice(&points_slot.to_le_bytes());
                        let element_slot = core.data_slot(&element);
                        let _ = core.call_guest_fn(applier, &[info, element_slot], &[]);
                    }
                    let mut element = Vec::new();
                    element.extend_from_slice(&4u32.to_le_bytes());
                    element.extend_from_slice(&0u32.to_le_bytes());
                    element.extend_from_slice(&0u64.to_le_bytes());
                    let element_slot = core.data_slot(&element);
                    let _ = core.call_guest_fn(applier, &[info, element_slot], &[]);
                }
            }
            gate.x[0] = 0;
        }
        c_fn::CG_PATH_CREATE_WITH_TRANSFORMING_PATH => {
            let t = if x[1] != 0 {
                read_transform_ptr(core, x[1])
            } else {
                [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
            };
            let subpaths = state
                .uikit
                .wave2
                .paths
                .get(&x[0])
                .map(|path| path.path.flattened_subpaths())
                .unwrap_or_default();
            let token = uikit::wave2::misc::path_new(&mut state.uikit);
            if let Some(path) = state.uikit.wave2.paths.get_mut(&token) {
                for subpath in subpaths {
                    for (i, point) in subpath.iter().enumerate() {
                        let (px, py) = transform_apply(t, point.x as f64, point.y as f64);
                        let transformed =
                            coregraphics::CGPoint::new(px as f32, py as f32);
                        if i == 0 {
                            path.path.move_to(transformed);
                        } else {
                            path.path.add_line_to(transformed);
                        }
                    }
                }
            }
            gate.x[0] = token;
        }
        c_fn::UI_GRAPHICS_ADD_PDF_DESTINATION => {
            let name = state.nsstring_value_of(core, x[0]).unwrap_or_default();
            let point = gate_point(gate);
            if let Some(pdf) = state.uikit.wave2.pdf_stack.last_mut() {
                pdf.destinations.push((name, point.x, point.y));
            }
            gate.x[0] = 0;
        }
        c_fn::CG_RECT_STANDARDIZE => {
            let rect = gate_rect(gate);
            let x0 = rect.origin.x.min(rect.origin.x + rect.size.width);
            let y0 = rect.origin.y.min(rect.origin.y + rect.size.height);
            write_doubles_stret(
                core,
                gate,
                &[
                    x0 as f64,
                    y0 as f64,
                    rect.size.width.abs() as f64,
                    rect.size.height.abs() as f64,
                ],
            );
        }
        c_fn::CG_RECT_INTEGRAL => {
            let rect = gate_rect(gate);
            let x0 = rect.origin.x.floor();
            let y0 = rect.origin.y.floor();
            let x1 = (rect.origin.x + rect.size.width).ceil();
            let y1 = (rect.origin.y + rect.size.height).ceil();
            write_doubles_stret(
                core,
                gate,
                &[x0 as f64, y0 as f64, (x1 - x0) as f64, (y1 - y0) as f64],
            );
        }
        c_fn::CG_RECT_IS_NULL => {
            let rect = gate_rect(gate);
            gate.x[0] = u64::from(rect.origin.x.is_infinite() && rect.origin.y.is_infinite());
        }
        c_fn::CG_RECT_IS_INFINITE => {
            let rect = gate_rect(gate);
            gate.x[0] = u64::from(rect.size.width.is_infinite() || rect.size.height.is_infinite());
        }
        c_fn::CG_RECT_DIVIDE => {
            let rect = gate_rect(gate);
            let amount = gate_double(gate, 4) as f32;
            let edge = x[3];
            let (slice, remainder) = match edge {
                0 => (
                    CGRect::new(rect.origin.x, rect.origin.y, amount, rect.size.height),
                    CGRect::new(
                        rect.origin.x + amount,
                        rect.origin.y,
                        rect.size.width - amount,
                        rect.size.height,
                    ),
                ),
                1 => (
                    CGRect::new(rect.origin.x, rect.origin.y, rect.size.width, amount),
                    CGRect::new(
                        rect.origin.x,
                        rect.origin.y + amount,
                        rect.size.width,
                        rect.size.height - amount,
                    ),
                ),
                2 => (
                    CGRect::new(
                        rect.origin.x + rect.size.width - amount,
                        rect.origin.y,
                        amount,
                        rect.size.height,
                    ),
                    CGRect::new(
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width - amount,
                        rect.size.height,
                    ),
                ),
                _ => (
                    CGRect::new(
                        rect.origin.x,
                        rect.origin.y + rect.size.height - amount,
                        rect.size.width,
                        amount,
                    ),
                    CGRect::new(
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width,
                        rect.size.height - amount,
                    ),
                ),
            };
            let write_rect = |core: &BridgeCore, ptr: u64, rect: CGRect| {
                if ptr != 0 {
                    let mut bytes = Vec::new();
                    for value in [
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width,
                        rect.size.height,
                    ] {
                        bytes.extend_from_slice(&(value as f64).to_le_bytes());
                    }
                    let _ = core.write_bytes(ptr, &bytes);
                }
            };
            write_rect(core, x[0], slice);
            write_rect(core, x[1], remainder);
            gate.x[0] = 0;
        }
        c_fn::CG_RECT_CONTAINS_RECT => {
            let a = gate_rect(gate);
            let b = CGRect::new(
                gate_double(gate, 4) as f32,
                gate_double(gate, 5) as f32,
                gate_double(gate, 6) as f32,
                gate_double(gate, 7) as f32,
            );
            gate.x[0] = u64::from(
                b.origin.x >= a.origin.x
                    && b.origin.y >= a.origin.y
                    && b.origin.x + b.size.width <= a.origin.x + a.size.width
                    && b.origin.y + b.size.height <= a.origin.y + a.size.height,
            );
        }
        c_fn::CG_AFFINE_TRANSFORM_SCALE => {
            let t = read_transform_ptr(core, x[0]);
            let sx = gate_double(gate, 0);
            let sy = gate_double(gate, 1);
            write_transform(
                core,
                gate.x[8],
                [t[0] * sx, t[1] * sx, t[2] * sy, t[3] * sy, t[4], t[5]],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_TRANSLATE => {
            let t = read_transform_ptr(core, x[0]);
            let tx = gate_double(gate, 0);
            let ty = gate_double(gate, 1);
            write_transform(
                core,
                gate.x[8],
                [
                    t[0],
                    t[1],
                    t[2],
                    t[3],
                    t[4] + tx * t[0] + ty * t[2],
                    t[5] + tx * t[1] + ty * t[3],
                ],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_ROTATE => {
            let t = read_transform_ptr(core, x[0]);
            let angle = gate_double(gate, 0);
            let (cos, sin) = (angle.cos(), angle.sin());
            write_transform(
                core,
                gate.x[8],
                [
                    t[0] * cos + t[2] * sin,
                    t[1] * cos + t[3] * sin,
                    -t[0] * sin + t[2] * cos,
                    -t[1] * sin + t[3] * cos,
                    t[4],
                    t[5],
                ],
            );
            gate.x[0] = gate.x[8];
        }
        c_fn::CG_BITMAP_CONTEXT_GET_BITS_PER_COMPONENT => gate.x[0] = 8,
        c_fn::CG_BITMAP_CONTEXT_GET_BITS_PER_PIXEL => gate.x[0] = 32,
        c_fn::CG_BITMAP_CONTEXT_GET_COLOR_SPACE => gate.x[0] = 1,
        c_fn::CG_BITMAP_CONTEXT_GET_ALPHA_INFO => gate.x[0] = 1,
        c_fn::CG_BITMAP_CONTEXT_GET_BITMAP_INFO => gate.x[0] = 0,
        c_fn::CG_DATA_PROVIDER_CREATE_WITH_FILENAME => {
            let path = core.read_cstr(x[0]).unwrap_or_default();
            let path_id = state.foundation.nsstring(&path);
            let bytes = match state.foundation.send_class_message(
                "NSData",
                "dataWithContentsOfFile:",
                &[FoundationValue::Object(path_id)],
            ) {
                Ok(FoundationValue::Object(id)) => {
                    state.foundation.nsdata_bytes(id).unwrap_or_default()
                }
                _ => Vec::new(),
            };
            let token = state.next_cg_token;
            state.next_cg_token += 1;
            state.cg_data_providers.insert(token, bytes);
            gate.x[0] = token;
        }
        c_fn::CG_COLOR_GET_COLOR_SPACE => gate.x[0] = 1,
        _ => return Ok(false),
    }
    Ok(true)
}

fn gradient_color_at(stops: &[(f32, coregraphics::CGColor)], t: f32) -> coregraphics::CGColor {
    if stops.is_empty() {
        return coregraphics::CGColor::black();
    }
    let mut sorted = stops.to_vec();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    if t <= sorted[0].0 {
        return sorted[0].1;
    }
    for pair in sorted.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if t >= a.0 && t <= b.0 {
            let span = (b.0 - a.0).max(f32::EPSILON);
            let f = (t - a.0) / span;
            return coregraphics::CGColor::new(
                a.1.r + (b.1.r - a.1.r) * f,
                a.1.g + (b.1.g - a.1.g) * f,
                a.1.b + (b.1.b - a.1.b) * f,
                a.1.a + (b.1.a - a.1.a) * f,
            );
        }
    }
    sorted[sorted.len() - 1].1
}


// --- NSString / NSAttributedString drawing categories ---

/// One laid-out line: styled fragments and its height.
struct DrawLine {
    fragments: Vec<(String, coregraphics::CGFont, coregraphics::CGColor)>,
    width: f32,
    height: f32,
}

fn default_draw_font() -> coregraphics::CGFont {
    coregraphics::CGFont::styled("Helvetica", 12.0, 0.0, false, false, false)
}

/// Font, color, and paragraph style from an attributes
/// dictionary address (0 = nil attributes).
fn draw_style_from_attrs(
    state: &mut HleState,
    core: &mut BridgeCore,
    dict_addr: u64,
) -> (coregraphics::CGFont, coregraphics::CGColor, Option<uikit::wave2::text::ParagraphStyleState>) {
    let mut font = default_draw_font();
    let mut color = coregraphics::CGColor::black();
    let mut paragraph = None;
    if dict_addr != 0 {
        if let Some(id) = state.foundation_id_of(core, dict_addr) {
            for (name, value) in foundation_dict_to_attrs(state, core, id) {
                match (name.as_str(), value) {
                    ("NSFont", uikit::AttrValue::Font(f)) => font = f,
                    ("NSColor" | "NSForegroundColor", uikit::AttrValue::Color(c)) => color = c,
                    ("NSParagraphStyle", uikit::AttrValue::Object(handle)) => {
                        paragraph = state
                            .uikit
                            .wave2
                            .textkit
                            .paragraph_styles
                            .get(&handle)
                            .cloned();
                    }
                    _ => {}
                }
            }
        }
    }
    (font, color, paragraph)
}

/// Paragraph style of an attributed string (from its first
/// attribute dictionary).
fn attributed_paragraph_style(
    state: &mut HleState,
    core: &mut BridgeCore,
    id: ObjectId,
) -> Option<uikit::wave2::text::ParagraphStyleState> {
    let class = state
        .foundation
        .object_class_name(id)
        .unwrap_or_else(|_| "NSAttributedString".to_string());
    let dict = match state.foundation.send_message(
        &class,
        "attributesAtIndex:effectiveRange:",
        id,
        &[FoundationValue::Int(0), FoundationValue::GuestAddr(0)],
    ) {
        Ok(FoundationValue::Object(dict)) => dict,
        _ => return None,
    };
    for (name, value) in foundation_dict_to_attrs(state, core, dict) {
        if name == "NSParagraphStyle" {
            if let uikit::AttrValue::Object(handle) = value {
                return state
                    .uikit
                    .wave2
                    .textkit
                    .paragraph_styles
                    .get(&handle)
                    .cloned();
            }
        }
    }
    None
}

/// Lay runs into lines. `max_width` wraps at word boundaries
/// when present; `truncate` clips over-wide lines with an
/// ellipsis instead of wrapping.
fn layout_draw_lines(
    runs: &[uikit::AttrRun],
    default_font: &coregraphics::CGFont,
    default_color: coregraphics::CGColor,
    max_width: Option<f32>,
    truncate: bool,
    line_spacing: f32,
) -> Vec<DrawLine> {
    // Flatten into words carrying their run style. Newlines
    // force line breaks.
    struct Word {
        text: String,
        font: coregraphics::CGFont,
        color: coregraphics::CGColor,
        width: f32,
        break_after: bool,
    }
    let mut words: Vec<Word> = Vec::new();
    for run in runs {
        let font = run.font.clone().unwrap_or_else(|| default_font.clone());
        let color = run.color.unwrap_or(default_color);
        let mut current = String::new();
        let flush = |words: &mut Vec<Word>, text: &mut String, break_after: bool| {
            if !text.is_empty() || break_after {
                let width = font.measure_text(text);
                words.push(Word {
                    text: std::mem::take(text),
                    font: font.clone(),
                    color,
                    width,
                    break_after,
                });
            }
        };
        for ch in run.text.chars() {
            if ch == '\n' {
                flush(&mut words, &mut current, true);
            } else if ch == ' ' {
                current.push(ch);
                flush(&mut words, &mut current, false);
            } else {
                current.push(ch);
            }
        }
        flush(&mut words, &mut current, false);
    }
    if words.is_empty() {
        return vec![DrawLine {
            fragments: Vec::new(),
            width: 0.0,
            height: default_font.line_height() + line_spacing,
        }];
    }
    let mut lines: Vec<DrawLine> = Vec::new();
    let mut line: Vec<Word> = Vec::new();
    let mut line_width = 0.0f32;
    let finish_line = |lines: &mut Vec<DrawLine>, line: &mut Vec<Word>, width: f32| {
        let height = line
            .iter()
            .map(|w| w.font.line_height())
            .fold(0.0f32, f32::max)
            + line_spacing;
        let height = if height <= line_spacing {
            default_font.line_height() + line_spacing
        } else {
            height
        };
        let fragments = std::mem::take(line)
            .into_iter()
            .map(|w| (w.text, w.font, w.color))
            .collect();
        lines.push(DrawLine {
            fragments,
            width,
            height,
        });
    };
    for word in words {
        let over = max_width.map(|max| line_width + word.width > max && !line.is_empty());
        if over == Some(true) && !truncate {
            finish_line(&mut lines, &mut line, line_width);
            line_width = 0.0;
        }
        line_width += word.width;
        let brk = word.break_after;
        line.push(word);
        if brk {
            finish_line(&mut lines, &mut line, line_width);
            line_width = 0.0;
        }
    }
    if !line.is_empty() || lines.is_empty() {
        finish_line(&mut lines, &mut line, line_width);
    }
    if truncate {
        if let Some(max) = max_width {
            for line in &mut lines {
                if line.width <= max {
                    continue;
                }
                // Clip fragments to the width with an ellipsis.
                let mut kept: Vec<(String, coregraphics::CGFont, coregraphics::CGColor)> =
                    Vec::new();
                let mut used = 0.0f32;
                let ellipsis = "…";
                for (text, font, color) in std::mem::take(&mut line.fragments) {
                    let ellipsis_width = font.measure_text(ellipsis);
                    let mut clipped = String::new();
                    for ch in text.chars() {
                        let w = font.measure_text(&ch.to_string());
                        if used + w + ellipsis_width > max {
                            break;
                        }
                        clipped.push(ch);
                        used += w;
                    }
                    let done = clipped.len() < text.len();
                    if !clipped.is_empty() {
                        kept.push((clipped, font.clone(), color));
                    }
                    if done {
                        kept.push((ellipsis.to_string(), font, color));
                        used += ellipsis_width;
                        break;
                    }
                }
                line.width = used;
                line.fragments = kept;
            }
        }
    }
    lines
}

fn draw_lines_into(
    state: &mut HleState,
    lines: &[DrawLine],
    origin: coregraphics::CGPoint,
    rect_width: Option<f32>,
    alignment: i64,
    clip_bottom: Option<f32>,
) {
    let Some(context) = uikit::wave2::misc::graphics_current(&mut state.uikit) else {
        return;
    };
    let mut y = origin.y;
    for line in lines {
        if let Some(bottom) = clip_bottom {
            if y >= bottom {
                break;
            }
        }
        let mut x = origin.x;
        if let Some(width) = rect_width {
            x += match alignment {
                1 => (width - line.width) / 2.0,
                2 => width - line.width,
                _ => 0.0,
            };
        }
        for (text, font, color) in &line.fragments {
            if !text.is_empty() {
                context.draw_text(text, coregraphics::CGPoint::new(x, y), font, *color);
                x += font.measure_text(text);
            }
        }
        y += line.height;
    }
}

fn measure_lines(lines: &[DrawLine]) -> (f64, f64) {
    let width = lines.iter().map(|l| l.width).fold(0.0f32, f32::max);
    let height: f32 = lines.iter().map(|l| l.height).sum();
    (width as f64, height as f64)
}

/// Guest UIKit NSString drawing bridge: draw `text` into the
/// current graphics context (the guest drawRect: cache)
/// with a host font built from the guest font parameters.
pub(crate) fn guest_draw_string(
    state: &mut HleState,
    text: &str,
    font: &coregraphics::CGFont,
    color: coregraphics::CGColor,
    origin: coregraphics::CGPoint,
    rect: Option<coregraphics::CGRect>,
    alignment: i64,
) {
    let runs = vec![uikit::AttrRun {
        text: text.to_string(),
        font: None,
        color: None,
    }];
    let (max_width, clip_bottom) = match rect {
        Some(rect) => (Some(rect.size.width), Some(rect.origin.y + rect.size.height)),
        None => (None, None),
    };
    let lines = layout_draw_lines(&runs, font, color, max_width, false, 0.0);
    draw_lines_into(
        state,
        &lines,
        origin,
        rect.map(|r| r.size.width),
        alignment,
        clip_bottom,
    );
}

/// Guest UIKit NSString measure bridge.
pub(crate) fn guest_measure_string(
    text: &str,
    font: &coregraphics::CGFont,
) -> (f64, f64) {
    let runs = vec![uikit::AttrRun {
        text: text.to_string(),
        font: None,
        color: None,
    }];
    let lines = layout_draw_lines(&runs, font, coregraphics::CGColor::black(), None, false, 0.0);
    measure_lines(&lines)
}

/// The UIKit drawing categories on NSString and
/// NSAttributedString. Returns None for other selectors.
fn string_drawing_interception(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let attributed = class.contains("AttributedString");
    let selector = call.selector.as_str();
    let drawing = matches!(
        selector,
        "drawAtPoint:withAttributes:"
            | "drawInRect:withAttributes:"
            | "sizeWithAttributes:"
            | "boundingRectWithSize:options:attributes:context:"
            | "drawAtPoint:withFont:"
            | "sizeWithFont:"
            | "sizeWithFont:constrainedToSize:"
            | "sizeWithFont:constrainedToSize:lineBreakMode:"
            | "drawAtPoint:withFont:constrainedToSize:lineBreakMode:"
            | "drawInRect:withFont:"
            | "drawInRect:withFont:lineBreakMode:alignment:"
            | "drawAtPoint:"
            | "drawInRect:"
            | "size"
            | "boundingRectWithSize:options:context:"
            | "drawWithRect:options:attributes:context:"
    );
    if !drawing {
        return None;
    }
    let id = state.foundation_id_of(core, call.object_addr)?;
    let runs: Vec<uikit::AttrRun> = if attributed {
        foundation_attributed_runs(state, core, id)
    } else {
        let text = state.foundation.nsstring_value(id).unwrap_or_default();
        vec![uikit::AttrRun {
            text,
            font: None,
            color: None,
        }]
    };
    let d = |n: usize| call.args.double(n) as f32;
    let point = coregraphics::CGPoint::new(d(0), d(1));
    let rect = CGRect::new(d(0), d(1), d(2), d(3));
    let font_of = |state: &HleState, core: &BridgeCore, addr: u64| -> coregraphics::CGFont {
        core.lookup_object(addr)
            .and_then(|(_, handle)| state.uikit.fonts.get(&handle).cloned())
            .unwrap_or_else(default_draw_font)
    };
    let result = match selector {
        "drawAtPoint:withAttributes:" => {
            let (font, color, paragraph) =
                draw_style_from_attrs(state, core, call.args.ints[0]);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let lines = layout_draw_lines(&runs, &font, color, None, false, spacing);
            draw_lines_into(state, &lines, point, None, 0, None);
            MsgSendResult::Void
        }
        "drawInRect:withAttributes:" => {
            let (font, color, paragraph) =
                draw_style_from_attrs(state, core, call.args.ints[0]);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let alignment = paragraph.as_ref().map(|p| p.alignment).unwrap_or(0);
            let truncate = paragraph
                .as_ref()
                .map(|p| (4..=6).contains(&p.line_break_mode))
                .unwrap_or(false);
            let lines = layout_draw_lines(
                &runs,
                &font,
                color,
                Some(rect.size.width),
                truncate,
                spacing,
            );
            draw_lines_into(
                state,
                &lines,
                rect.origin,
                Some(rect.size.width),
                alignment,
                Some(rect.origin.y + rect.size.height),
            );
            MsgSendResult::Void
        }
        "sizeWithAttributes:" => {
            let (font, color, paragraph) =
                draw_style_from_attrs(state, core, call.args.ints[0]);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let lines = layout_draw_lines(&runs, &font, color, None, false, spacing);
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Size(w, h)
        }
        "boundingRectWithSize:options:attributes:context:" => {
            let size = coregraphics::CGSize::new(d(0), d(1));
            let options = call.args.ints[0];
            let (font, color, paragraph) =
                draw_style_from_attrs(state, core, call.args.ints[1]);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let wraps = options & 1 != 0 && size.width > 0.0;
            let truncate = !wraps
                && paragraph
                    .as_ref()
                    .map(|p| (4..=6).contains(&p.line_break_mode))
                    .unwrap_or(false);
            let max_width = if wraps || truncate {
                Some(size.width)
            } else {
                None
            };
            let lines = layout_draw_lines(&runs, &font, color, max_width, truncate, spacing);
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Rect(0.0, 0.0, w, h)
        }
        "drawAtPoint:withFont:" => {
            let font = font_of(state, core, call.args.ints[0]);
            let lines = layout_draw_lines(
                &runs,
                &font,
                coregraphics::CGColor::black(),
                None,
                false,
                0.0,
            );
            draw_lines_into(state, &lines, point, None, 0, None);
            MsgSendResult::Void
        }
        "sizeWithFont:" => {
            let font = font_of(state, core, call.args.ints[0]);
            let lines = layout_draw_lines(
                &runs,
                &font,
                coregraphics::CGColor::black(),
                None,
                false,
                0.0,
            );
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Size(w, h)
        }
        "sizeWithFont:constrainedToSize:" | "sizeWithFont:constrainedToSize:lineBreakMode:" => {
            let font = font_of(state, core, call.args.ints[0]);
            let size = coregraphics::CGSize::new(d(0), d(1));
            let mode = if selector.ends_with("lineBreakMode:") {
                call.args.ints[1] as i64
            } else {
                0
            };
            let truncate = (4..=6).contains(&mode);
            let max_width = if size.width > 0.0 {
                Some(size.width)
            } else {
                None
            };
            let lines = layout_draw_lines(
                &runs,
                &font,
                coregraphics::CGColor::black(),
                max_width,
                truncate,
                0.0,
            );
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Size(w, h)
        }
        "drawAtPoint:withFont:constrainedToSize:lineBreakMode:" => {
            let font = font_of(state, core, call.args.ints[0]);
            let size = coregraphics::CGSize::new(d(2), d(3));
            let mode = call.args.ints[1] as i64;
            let truncate = (4..=6).contains(&mode);
            let max_width = if size.width > 0.0 {
                Some(size.width)
            } else {
                None
            };
            let lines = layout_draw_lines(
                &runs,
                &font,
                coregraphics::CGColor::black(),
                max_width,
                truncate,
                0.0,
            );
            draw_lines_into(state, &lines, point, None, 0, None);
            MsgSendResult::Void
        }
        "drawInRect:withFont:" | "drawInRect:withFont:lineBreakMode:alignment:" => {
            let font = font_of(state, core, call.args.ints[0]);
            let (mode, alignment) = if selector.ends_with("alignment:") {
                (call.args.ints[1] as i64, call.args.ints[2] as i64)
            } else {
                (0, 0)
            };
            let truncate = (4..=6).contains(&mode);
            let lines = layout_draw_lines(
                &runs,
                &font,
                coregraphics::CGColor::black(),
                Some(rect.size.width),
                truncate,
                0.0,
            );
            draw_lines_into(
                state,
                &lines,
                rect.origin,
                Some(rect.size.width),
                alignment,
                Some(rect.origin.y + rect.size.height),
            );
            MsgSendResult::Void
        }
        "drawAtPoint:" => {
            let paragraph = attributed_paragraph_style(state, core, id);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let lines = layout_draw_lines(
                &runs,
                &default_draw_font(),
                coregraphics::CGColor::black(),
                None,
                false,
                spacing,
            );
            draw_lines_into(state, &lines, point, None, 0, None);
            MsgSendResult::Void
        }
        "drawInRect:" => {
            let paragraph = attributed_paragraph_style(state, core, id);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let alignment = paragraph.as_ref().map(|p| p.alignment).unwrap_or(0);
            let truncate = paragraph
                .as_ref()
                .map(|p| (4..=6).contains(&p.line_break_mode))
                .unwrap_or(false);
            let lines = layout_draw_lines(
                &runs,
                &default_draw_font(),
                coregraphics::CGColor::black(),
                Some(rect.size.width),
                truncate,
                spacing,
            );
            draw_lines_into(
                state,
                &lines,
                rect.origin,
                Some(rect.size.width),
                alignment,
                Some(rect.origin.y + rect.size.height),
            );
            MsgSendResult::Void
        }
        "size" => {
            let paragraph = attributed_paragraph_style(state, core, id);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let lines = layout_draw_lines(
                &runs,
                &default_draw_font(),
                coregraphics::CGColor::black(),
                None,
                false,
                spacing,
            );
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Size(w, h)
        }
        "boundingRectWithSize:options:context:" => {
            let size = coregraphics::CGSize::new(d(0), d(1));
            let options = call.args.ints[0];
            let paragraph = attributed_paragraph_style(state, core, id);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let wraps = options & 1 != 0 && size.width > 0.0;
            let truncate = !wraps
                && paragraph
                    .as_ref()
                    .map(|p| (4..=6).contains(&p.line_break_mode))
                    .unwrap_or(false);
            let max_width = if wraps || truncate {
                Some(size.width)
            } else {
                None
            };
            let lines = layout_draw_lines(
                &runs,
                &default_draw_font(),
                coregraphics::CGColor::black(),
                max_width,
                truncate,
                spacing,
            );
            let (w, h) = measure_lines(&lines);
            MsgSendResult::Rect(0.0, 0.0, w, h)
        }
        "drawWithRect:options:attributes:context:" => {
            let options = call.args.ints[0];
            let (font, color, paragraph) =
                draw_style_from_attrs(state, core, call.args.ints[1]);
            let spacing = paragraph.as_ref().map(|p| p.line_spacing).unwrap_or(0.0);
            let alignment = paragraph.as_ref().map(|p| p.alignment).unwrap_or(0);
            let wraps = options & 1 != 0;
            let truncate = !wraps
                && paragraph
                    .as_ref()
                    .map(|p| (4..=6).contains(&p.line_break_mode))
                    .unwrap_or(false);
            let lines = layout_draw_lines(
                &runs,
                &font,
                color,
                Some(rect.size.width),
                truncate,
                spacing,
            );
            draw_lines_into(
                state,
                &lines,
                rect.origin,
                Some(rect.size.width),
                alignment,
                Some(rect.origin.y + rect.size.height),
            );
            MsgSendResult::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

/// NSString constant symbols and their values.
fn nsstring_constant(name: &str) -> Option<String> {
    let stripped = name.strip_prefix('_').unwrap_or(name);
    // Font text styles: UIFontTextStyleBody -> UICTFontTextStyleBody.
    if let Some(suffix) = stripped.strip_prefix("UIFontTextStyle") {
        return Some(format!("UICTFontTextStyle{suffix}"));
    }
    // Content size categories: UIContentSizeCategoryLarge ->
    // UICTContentSizeCategoryLarge.
    if let Some(suffix) = stripped.strip_prefix("UIContentSizeCategory") {
        if suffix != "DidChangeNotification" {
            return Some(format!("UICTContentSizeCategory{suffix}"));
        }
    }
    // Activity types: UIActivityTypeMail ->
    // com.apple.UIKit.activity.Mail.
    if let Some(suffix) = stripped.strip_prefix("UIActivityType") {
        return Some(format!("com.apple.UIKit.activity.{suffix}"));
    }
    // Color space names are their own values.
    if stripped.starts_with("kCGColorSpace") {
        return Some(stripped.to_string());
    }
    // Key command inputs are their own values.
    if stripped.starts_with("UIKeyInput") {
        return Some(stripped.to_string());
    }
    // Error domains and userInfo keys are their own values.
    if stripped.ends_with("ErrorDomain")
        || stripped.ends_with("ErrorKey")
        || stripped.starts_with("kCLError")
    {
        return Some(stripped.to_string());
    }
    Some(match name {
        "_UIApplicationOpenSettingsURLString" => "app-settings:".to_string(),
        "_UIApplicationOpenNotificationSettingsURLString" => {
            "app-settings:notifications".to_string()
        }
        "_UIPasteboardNameGeneral" => "Apple CFPasteboard general".to_string(),
        "_UIMenuApplication" => "com.apple.menu.application".to_string(),
        "_UIMenuFile" => "com.apple.menu.file".to_string(),
        "_UIMenuEdit" => "com.apple.menu.edit".to_string(),
        "_UIMenuView" => "com.apple.menu.view".to_string(),
        "_UIMenuWindow" => "com.apple.menu.window".to_string(),
        "_UIMenuHelp" => "com.apple.menu.help".to_string(),
        "_UIMenuFormat" => "com.apple.menu.format".to_string(),
        "_UIMenuTextStyle" => "com.apple.menu.textStyle".to_string(),
        "_UIMenuSpelling" => "com.apple.menu.spelling".to_string(),
        "_UIMenuSubstitutions" => "com.apple.menu.substitutions".to_string(),
        "_UIMenuTransformations" => "com.apple.menu.transformations".to_string(),
        "_UIMenuSpeech" => "com.apple.menu.speech".to_string(),
        "_UIMenuFind" => "com.apple.menu.find".to_string(),
        "_UIMenuShare" => "com.apple.menu.share".to_string(),
        "_UIMenuLearn" => "com.apple.menu.learn".to_string(),
        "_NSRunLoopCommonModes" => "kCFRunLoopCommonModes".to_string(),
        "_NSDefaultRunLoopMode" => "kCFRunLoopDefaultMode".to_string(),
        "_NSOriginalFontAttributeName" => "NSOriginalFont".to_string(),
        "_NSToolTipAttributeName" => "NSToolTip".to_string(),
        "_NSCursorAttributeName" => "NSCursor".to_string(),
        "_NSGlyphInfoAttributeName" => "NSGlyphInfo".to_string(),
        "_NSCharacterShapeAttributeName" => "NSCharacterShape".to_string(),
        "_NSMarkedClauseSegmentAttributeName" => "NSMarkedClauseSegment".to_string(),
        "_NSWritingDirectionAttributeName" => "NSWritingDirection".to_string(),
        "_NSFontAttributeName" => "NSFont".to_string(),
        "_NSForegroundColorAttributeName" => "NSForegroundColor".to_string(),
        "_NSBackgroundColorAttributeName" => "NSBackgroundColor".to_string(),
        "_NSStrokeColorAttributeName" => "NSStrokeColor".to_string(),
        "_NSStrokeWidthAttributeName" => "NSStrokeWidth".to_string(),
        "_NSParagraphStyleAttributeName" => "NSParagraphStyle".to_string(),
        "_NSUnderlineStyleAttributeName" => "NSUnderlineStyle".to_string(),
        "_NSUnderlineColorAttributeName" => "NSUnderlineColor".to_string(),
        "_NSStrikethroughStyleAttributeName" => "NSStrikethrough".to_string(),
        "_NSStrikethroughColorAttributeName" => "NSStrikethroughColor".to_string(),
        "_NSKernAttributeName" => "NSKern".to_string(),
        "_NSLigatureAttributeName" => "NSLigature".to_string(),
        "_NSObliquenessAttributeName" => "NSObliqueness".to_string(),
        "_NSExpansionAttributeName" => "NSExpansion".to_string(),
        "_NSShadowAttributeName" => "NSShadow".to_string(),
        "_NSVerticalGlyphFormAttributeName" => "NSVerticalGlyphForm".to_string(),
        "_NSAttachmentAttributeName" => "NSAttachment".to_string(),
        "_NSLinkAttributeName" => "NSLink".to_string(),
        "_NSBaselineOffsetAttributeName" => "NSBaselineOffset".to_string(),
        "_NSTextEffectAttributeName" => "NSTextEffect".to_string(),
        "_NSLocalizedDescriptionKey" => "NSLocalizedDescription".to_string(),
        "_NSURLSessionDownloadTaskResumeData" => "NSURLSessionDownloadTaskResumeData".to_string(),
        "_AVAudioSessionCategoryPlayback" => "AVAudioSessionCategoryPlayback".to_string(),
        "_AVAudioSessionCategoryAmbient" => "AVAudioSessionCategoryAmbient".to_string(),
        "_AVAudioSessionCategorySoloAmbient" => "AVAudioSessionCategorySoloAmbient".to_string(),
        "_AVAudioSessionCategoryRecord" => "AVAudioSessionCategoryRecord".to_string(),
        "_AVAudioSessionCategoryPlayAndRecord" => "AVAudioSessionCategoryPlayAndRecord".to_string(),
        "_UIApplicationLaunchOptionsURLKey" => "UIApplicationLaunchOptionsURLKey".to_string(),
        "_UIApplicationLaunchOptionsSourceApplicationKey" => "UIApplicationLaunchOptionsSourceApplicationKey".to_string(),
        "_UIApplicationLaunchOptionsRemoteNotificationKey" => "UIApplicationLaunchOptionsRemoteNotificationKey".to_string(),
        "_UIApplicationLaunchOptionsLocalNotificationKey" => "UIApplicationLaunchOptionsLocalNotificationKey".to_string(),
        "_UIApplicationLaunchOptionsAnnotationKey" => "UIApplicationLaunchOptionsAnnotationKey".to_string(),
        "_UIApplicationLaunchOptionsOpenInPlaceKey" => "UIApplicationLaunchOptionsOpenInPlaceKey".to_string(),
        "_UIApplicationLaunchOptionsUserActivityDictionaryKey" => "UIApplicationLaunchOptionsUserActivityDictionaryKey".to_string(),
        "_UIApplicationLaunchOptionsUserActivityTypeKey" => "UIApplicationLaunchOptionsUserActivityTypeKey".to_string(),
        "_UIApplicationLaunchOptionsShortcutItemKey" => "UIApplicationLaunchOptionsShortcutItemKey".to_string(),
        "_NSUserActivityTypeBrowsingWeb" => "NSUserActivityTypeBrowsingWeb".to_string(),
        "_NSHTTPCookieName" => "Name".to_string(),
        "_NSHTTPCookieValue" => "Value".to_string(),
        "_NSHTTPCookiePath" => "Path".to_string(),
        "_NSHTTPCookieDomain" => "Domain".to_string(),
        "_NSHTTPCookieExpires" => "Expires".to_string(),
        _ => {
            // UIKit notification and user-info-key constants
            // are their own values.
            let identity = stripped.starts_with("UI")
                && (stripped.ends_with("Notification") || stripped.ends_with("Key"));
            if identity {
                stripped.to_string()
            } else {
                return None;
            }
        }
    })
}

/// Resolve one imported symbol to its HLE address. Classes are
/// registered on demand; unrouted classes become placeholders.
fn resolve_hle_symbol(
    core: &mut BridgeCore,
    state: &mut HleState,
    name: &str,
) -> Option<u64> {
    if let Some((stub_kind, index)) = stub_for_symbol(name) {
        return Some(core.stub_addr(stub_kind, index));
    }
    if let Some(index) = c_fn_for_symbol(name) {
        return Some(core.stub_addr(kind::C_FN, index as u64));
    }
    if let Some(addr) = crate::guest_libsystem::data_symbol(core, state, name) {
        return Some(addr);
    }
    if let Some(class) = name.strip_prefix("_OBJC_CLASS_$_") {
        let addr = core.register_hle_class_chain(class, &|c| state.superclass_of(c));
        if !state.is_routed(class) {
            state.placeholders.insert(class.to_string());
        }
        return Some(addr);
    }
    if let Some(class) = name.strip_prefix("_OBJC_METACLASS_$_") {
        core.register_hle_class_chain(class, &|c| state.superclass_of(c));
        if !state.is_routed(class) {
            state.placeholders.insert(class.to_string());
        }
        return core.metaclass_object(class);
    }
    match name {
        "___CFConstantStringClassReference" => return Some(core.cfstring_isa()),
        "__objc_empty_cache" => return Some(core.empty_cache_addr()),
        "___stack_chk_guard" => return Some(core.stack_guard_addr()),
        "__dispatch_main_q" => return Some(core.main_queue_addr()),
        "__NSConcreteStackBlock" => return Some(core.stack_block_isa()),
        "__NSConcreteGlobalBlock" => return Some(core.global_block_isa()),
        "__NSConcreteMallocBlock" => {
            return core.class_object("__NSConcreteMallocBlock");
        }
        "___NSArray0__" => {
            let id = state.foundation.nsarray(&[]);
            return Some(core.object_addr_for("NSArray", id.0));
        }
        "___NSDictionary0__" => {
            let id = state.foundation.nsdictionary(&[]).ok()?;
            return Some(core.object_addr_for("NSDictionary", id.0));
        }
        _ => {}
    }
    if let Some(value) = nsstring_constant(name) {
        if let Some(&addr) = state.string_constants.get(name) {
            return Some(addr);
        }
        // The symbol is an NSString *const variable: the GOT
        // slot receives the variable's address and guest code
        // loads through it, so hand back a slot holding the
        // object address, not the object address itself.
        let id = state.foundation.nsstring(&value);
        let object = core.object_addr_for("NSString", id.0);
        let addr = core.data_slot(&object.to_le_bytes());
        state.string_constants.insert(name.to_string(), addr);
        return Some(addr);
    }
    if let Some(&addr) = state.data_constants.get(name) {
        return Some(addr);
    }
    let slot = match name {
        "_CGAffineTransformIdentity" => {
            let mut bytes = Vec::new();
            for v in [1.0f64, 0.0, 0.0, 1.0, 0.0, 0.0] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            core.data_slot(&bytes)
        }
        "_CGPointZero" | "_CGSizeZero" => core.data_slot(&[0u8; 16]),
        "_CGRectZero" | "_UIEdgeInsetsZero" => core.data_slot(&[0u8; 32]),
        "_UIFontWeightUltraLight" => core.data_slot(&(-0.8f64).to_le_bytes()),
        "_UIFontWeightThin" => core.data_slot(&(-0.6f64).to_le_bytes()),
        "_UIFontWeightLight" => core.data_slot(&(-0.4f64).to_le_bytes()),
        "_UIFontWeightRegular" => core.data_slot(&0.0f64.to_le_bytes()),
        "_UIFontWeightMedium" => core.data_slot(&0.23f64.to_le_bytes()),
        "_UIFontWeightSemibold" => core.data_slot(&0.3f64.to_le_bytes()),
        "_UIFontWeightBold" => core.data_slot(&0.4f64.to_le_bytes()),
        "_UIFontWeightHeavy" => core.data_slot(&0.56f64.to_le_bytes()),
        "_UIFontWeightBlack" => core.data_slot(&0.62f64.to_le_bytes()),
        // UIAccessibilityTraitButton = 1 << 0.
        "_UIAccessibilityTraitButton" => core.data_slot(&1u64.to_le_bytes()),
        "_UIAccessibilityTraitNone" => core.data_slot(&0u64.to_le_bytes()),
        "_UIAccessibilityTraitLink" => core.data_slot(&2u64.to_le_bytes()),
        "_UIAccessibilityTraitHeader" => core.data_slot(&(1u64 << 16).to_le_bytes()),
        "_UIAccessibilityTraitImage" => core.data_slot(&4u64.to_le_bytes()),
        "_UIAccessibilityTraitSelected" => core.data_slot(&8u64.to_le_bytes()),
        "_UIAccessibilityTraitPlaysSound" => core.data_slot(&16u64.to_le_bytes()),
        "_UIAccessibilityTraitKeyboardKey" => core.data_slot(&32u64.to_le_bytes()),
        "_UIAccessibilityTraitStaticText" => core.data_slot(&64u64.to_le_bytes()),
        "_UIAccessibilityTraitSummaryElement" => core.data_slot(&128u64.to_le_bytes()),
        "_UIAccessibilityTraitNotEnabled" => core.data_slot(&256u64.to_le_bytes()),
        "_UIAccessibilityTraitUpdatesFrequently" => core.data_slot(&512u64.to_le_bytes()),
        "_UIAccessibilityTraitStartsMediaSession" => core.data_slot(&1024u64.to_le_bytes()),
        "_UIAccessibilityTraitAdjustable" => core.data_slot(&2048u64.to_le_bytes()),
        "_UIAccessibilityTraitAllowsDirectInteraction" => {
            core.data_slot(&4096u64.to_le_bytes())
        }
        "_UIAccessibilityTraitCausesPageTurn" => core.data_slot(&8192u64.to_le_bytes()),
        "_UIAccessibilityTraitTabBar" => core.data_slot(&16384u64.to_le_bytes()),
        "_UIAccessibilityTraitSearchField" => core.data_slot(&2097152u64.to_le_bytes()),
        "_UILayoutPriorityRequired" => core.data_slot(&1000.0f64.to_le_bytes()),
        "_UILayoutPriorityDefaultHigh" => core.data_slot(&750.0f64.to_le_bytes()),
        "_UILayoutPriorityDefaultLow" => core.data_slot(&250.0f64.to_le_bytes()),
        "_UILayoutPriorityFittingSizeLevel" => core.data_slot(&50.0f64.to_le_bytes()),
        "_CGRectNull" => {
            let mut bytes = Vec::new();
            for v in [f64::INFINITY, f64::INFINITY, 0.0, 0.0] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            core.data_slot(&bytes)
        }
        "_CGRectInfinite" => {
            let mut bytes = Vec::new();
            for v in [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            core.data_slot(&bytes)
        }
        "_NSDirectionalEdgeInsetsZero" => core.data_slot(&[0u8; 32]),
        "_UIOffsetZero" | "_CGVectorZero" => core.data_slot(&[0u8; 16]),
        _ => return None,
    };
    state.data_constants.insert(name.to_string(), slot);
    Some(slot)
}

/// Register the hand-routed classes in the bridge class
/// table before binding. Registry-only classes register
/// lazily on first lookup (see `HleState::ensure_class`).
fn pre_register_classes(core: &mut BridgeCore, state: &HleState) {
    let mut names: Vec<String> = Vec::new();
    for class in &state.uikit.objc.classes {
        names.push(class.name.clone());
    }
    for class in &state.foundation.objc.classes {
        names.push(class.name.clone());
    }
    for extra in [
        "UIResponder",
        "UIApplication",
        "NSUserDefaults",
        "NSValue",
        "NSString",
        "NSMutableString",
    ] {
        names.push(extra.to_string());
    }
    // The full SDK surface registers lazily: registry
    // classes materialize on first lookup (`objc_getClass`,
    // `NSClassFromString`, the binder's class symbols)
    // through `HleState::ensure_class`, so launch pays only
    // for the routed classes above plus what the app
    // touches. Registering all 7,225 registry classes here
    // cost most of the bridge_setup phase.
    names.sort();
    names.dedup();
    for name in names {
        core.register_hle_class_chain(&name, &|class| state.superclass_of(class));
    }
}

/// One shipped image (embedded framework or dylib) loaded
/// beside the main executable.
struct ShippedImage {
    install_name: String,
    image: macho_parser::MachOImage,
    file: Vec<u8>,
    slide: u64,
    /// Image-relative path inside the guest system image;
    /// empty for images shipped inside an IPA.
    label: String,
}

/// Address span of the segments `map_image` maps: the
/// lowest vmaddr and the total span from there.
fn image_span(image: &macho_parser::MachOImage) -> (u64, u64) {
    let mut min = u64::MAX;
    let mut end = 0u64;
    for segment in &image.segments {
        if segment.filesize == 0 && segment.initprot == 0 {
            continue;
        }
        min = min.min(segment.vmaddr);
        end = end.max(segment.vmaddr.saturating_add(segment.vmsize));
    }
    if min == u64::MAX {
        (0, 0)
    } else {
        (min, end.saturating_sub(min))
    }
}

/// Discover the IPA's shipped images: `.framework` bundles
/// through `discover_frameworks`, plus plain dylibs sitting
/// directly under `Frameworks/`. Images come back in load
/// order (dependencies first) with slides assigned from a
/// cursor above the main executable's address range, so no
/// two images overlap. Encrypted binaries (nonzero cryptid)
/// are skipped and named in the second return value; their
/// symbols fall through to HLE and bulk stubs.
fn discover_shipped_images(
    ipa: &[u8],
    app_dir: &str,
) -> Result<(Vec<ShippedImage>, Vec<String>), BridgeError> {
    let archive = ipa_loader::IpaArchive::open(ipa.to_vec())
        .map_err(|e| BridgeError::Dispatch(format!("ipa archive: {e}")))?;
    let mut found: Vec<(String, Vec<u8>)> = Vec::new();
    let frameworks = ipa_loader::discover_frameworks(&archive, app_dir)
        .map_err(|e| BridgeError::Dispatch(format!("framework discovery: {e}")))?;
    for framework in &frameworks {
        let bytes = archive.read_required(&framework.binary_path).map_err(|e| {
            BridgeError::Dispatch(format!("framework {}: {e}", framework.binary_path))
        })?;
        found.push((framework.binary_path.clone(), bytes));
    }
    let app_prefix = if app_dir.ends_with('/') {
        app_dir.to_string()
    } else {
        format!("{app_dir}/")
    };
    for name in archive.names() {
        let Some(rest) = name.strip_prefix(app_prefix.as_str()) else {
            continue;
        };
        let Some(dylib) = rest.strip_prefix("Frameworks/") else {
            continue;
        };
        if dylib.contains('/') || !dylib.ends_with(".dylib") {
            continue;
        }
        if found.iter().any(|(path, _)| path.as_str() == name) {
            continue;
        }
        let bytes = archive
            .read_required(name)
            .map_err(|e| BridgeError::Dispatch(format!("dylib {name}: {e}")))?;
        found.push((name.to_string(), bytes));
    }
    let mut images: Vec<ShippedImage> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (path, bytes) in found {
        let image = <macho_parser::Parser as macho_parser::MachOParser>::parse(&bytes)
            .map_err(|e| BridgeError::Dispatch(format!("shipped image {path}: {e}")))?;
        let install_name = image.install_name.clone().unwrap_or_else(|| path.clone());
        if image.encryption_info.as_ref().map(|e| e.cryptid).unwrap_or(0) != 0 {
            skipped.push(install_name);
            continue;
        }
        images.push(ShippedImage {
            install_name,
            image,
            file: bytes,
            slide: 0,
            label: String::new(),
        });
    }
    // Load order: dependencies first. A dependency cycle
    // falls back to discovery order; binding goes through
    // the export graph, so order only sets initializer
    // order and flat-lookup precedence.
    let nodes: Vec<ImageNode> = images
        .iter()
        .map(|shipped| ImageNode {
            install_name: shipped.install_name.clone(),
            dependencies: shipped
                .image
                .dependencies
                .iter()
                .map(|dep| dep.name.clone())
                .collect(),
        })
        .collect();
    if let Ok(plan) = macho_loader::load_order(&nodes) {
        let mut ordered: Vec<ShippedImage> = Vec::with_capacity(images.len());
        for name in &plan.order {
            if let Some(pos) = images.iter().position(|s| &s.install_name == name) {
                ordered.push(images.remove(pos));
            }
        }
        ordered.extend(images);
        images = ordered;
    }
    // Slides: each image starts at the cursor; the cursor
    // advances past its span in 256 MiB steps. The main
    // executable lives near 0x1_0000_0000, shipped images
    // above 0x3_0000_0000, bridge regions at kernel-chosen
    // addresses, so fixed mappings never collide.
    let mut cursor: u64 = 0x3_0000_0000;
    for shipped in &mut images {
        let (min_vmaddr, span) = image_span(&shipped.image);
        shipped.slide = cursor.wrapping_sub(min_vmaddr);
        let step = span.div_ceil(0x1000_0000).max(1) * 0x1000_0000;
        cursor = cursor.saturating_add(step);
    }
    Ok((images, skipped))
}

/// Discover guest system images under a plain directory
/// layout: `System/Library/Frameworks/<F>.framework/<F>` and
/// `usr/lib/*.dylib`. Install names come from each image's
/// own LC_ID_DYLIB. Slides come from a cursor at
/// 0x5_0000_0000, above the shipped-image range, so system,
/// shipped, and main-executable mappings never collide.
/// Encrypted images are refused: a system image is ours to
/// build, never FairPlay content.
fn discover_system_images(
    root: &std::path::Path,
) -> Result<(Vec<ShippedImage>, Vec<String>), BridgeError> {
    // P3: the system image may be a directory tree or a packed
    // EROFS file; guest_image yields the same sorted entries
    // for both, so parsing and slide assignment below are
    // packaging-independent.
    let entries = crate::guest_image::system_image_entries(root)?;
    let mut images: Vec<ShippedImage> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for (label, bytes) in entries {
        // A wrong-architecture dylib in the image (the P2
        // artifact ships one x86_64 overlay) is refused the
        // way dyld refuses it: skipped, not a launch error.
        let cpu_type = bytes
            .get(4..8)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0);
        if cpu_type != 0x0100_000c {
            skipped.push(label);
            continue;
        }
        let image = <macho_parser::Parser as macho_parser::MachOParser>::parse(&bytes)
            .map_err(|e| BridgeError::Dispatch(format!("system image {label}: {e}")))?;
        if image.encryption_info.as_ref().map(|e| e.cryptid).unwrap_or(0) != 0 {
            return Err(BridgeError::Dispatch(format!(
                "system image {label} is encrypted"
            )));
        }
        let install_name = image.install_name.clone().unwrap_or_else(|| label.clone());
        images.push(ShippedImage {
            install_name,
            image,
            file: bytes,
            slide: 0,
            label,
        });
    }
    let mut cursor: u64 = 0x5_0000_0000;
    for shipped in &mut images {
        let (min_vmaddr, span) = image_span(&shipped.image);
        shipped.slide = cursor.wrapping_sub(min_vmaddr);
        let step = span.div_ceil(0x1000_0000).max(1) * 0x1000_0000;
        cursor = cursor.saturating_add(step);
    }
    Ok((images, skipped))
}

/// Order a combined image set dependencies-first. A cycle
/// falls back to the input order; binding goes through the
/// export graph either way.
fn order_images(images: Vec<ShippedImage>) -> Vec<ShippedImage> {
    let nodes: Vec<ImageNode> = images
        .iter()
        .map(|shipped| ImageNode {
            install_name: shipped.install_name.clone(),
            dependencies: shipped
                .image
                .dependencies
                .iter()
                .map(|dep| dep.name.clone())
                .collect(),
        })
        .collect();
    let mut images = images;
    if let Ok(plan) = macho_loader::load_order(&nodes) {
        let mut ordered: Vec<ShippedImage> = Vec::with_capacity(images.len());
        for name in &plan.order {
            if let Some(pos) = images.iter().position(|s| &s.install_name == name) {
                ordered.push(images.remove(pos));
            }
        }
        ordered.extend(images);
        ordered
    } else {
        images
    }
}

/// Split a run's dispatches by serving route: guest IMP
/// dispatches, and host-routed dispatches (successful
/// dispatch tally minus the guest-served ones). Both
/// come back as (class, selector, count), most-used first.
fn aggregate_dispatch_routes(
    core: &BridgeCore,
) -> (Vec<(String, String, u64)>, Vec<(String, String, u64)>) {
    let guest_counts: HashMap<(String, String), u64> = core
        .guest_imp_counts
        .iter()
        .map(|((class_id, selector_id), count)| {
            (
                (
                    core.intern_name(*class_id).to_string(),
                    core.intern_name(*selector_id).to_string(),
                ),
                *count,
            )
        })
        .collect();
    let mut host_counts: HashMap<(u32, u32), u64> = HashMap::new();
    for ((class_id, selector_id, ok), count) in &core.dispatch_counts {
        if *ok {
            *host_counts.entry((*class_id, *selector_id)).or_insert(0) += count;
        }
    }
    for (pair, count) in &core.guest_imp_counts {
        if let Some(host) = host_counts.get_mut(pair) {
            *host = host.saturating_sub(*count);
        }
    }
    let host_counts: HashMap<(String, String), u64> = host_counts
        .into_iter()
        .map(|((class_id, selector_id), count)| {
            (
                (
                    core.intern_name(class_id).to_string(),
                    core.intern_name(selector_id).to_string(),
                ),
                count,
            )
        })
        .collect();
    let finish = |counts: HashMap<(String, String), u64>| {
        let mut out: Vec<(String, String, u64)> = counts
            .into_iter()
            .filter(|(_, count)| *count > 0)
            .map(|((class, selector), count)| (class, selector, count))
            .collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
        out
    };
    (finish(guest_counts), finish(host_counts))
}

/// Resolve one import against the shipped-image export
/// graph. Two-level binds (ordinal > 0) look in the named
/// dependency; flat binds (ordinal -2/-3) search every
/// shipped image; self binds (ordinal 0) look in the
/// importing image when it is itself shipped. Ordinal -1
/// (the main executable) is not in the graph. Returns the
/// runtime address for a definition or a stub-and-resolver
/// stub; `None` falls through to HLE and bulk stubs.
fn graph_resolve(
    graph: &ExportGraph,
    deps: &[String],
    self_name: &str,
    name: &str,
    ordinal: i64,
) -> Option<(u64, String)> {
    let resolution = if ordinal > 0 {
        let dep = deps.get((ordinal - 1) as usize)?;
        match graph.resolve_in(dep, name) {
            GraphResolution::Unresolved { .. } => {
                // Two-level miss: the named library may be a
                // survey stub whose real counterpart reexports
                // from a guest dylib (Foundation.framework
                // reexports libswiftFoundation's Swift symbols
                // on a real system). Fall back to flat lookup
                // so those binds reach guest code instead of
                // bulk traps.
                graph.resolve_flat(name)
            }
            found => found,
        }
    } else if ordinal == 0 {
        graph.resolve_in(self_name, name)
    } else if ordinal == -2 || ordinal == -3 {
        graph.resolve_flat(name)
    } else {
        return None;
    };
    match resolution {
        GraphResolution::Defined { image, address, .. } => Some((address, image)),
        GraphResolution::StubAndResolver { image, stub, .. } => Some((stub, image)),
        GraphResolution::Unresolved { .. } => None,
    }
}

/// Resolve one import: shipped-image definitions first
/// (real guest code), then HLE implementations, then bulk
/// stubs so the app runs as far as its real behavior
/// allows instead of failing to bind. A weak import that
/// neither the graph nor the HLE resolves returns `None`
/// so the fixup layer binds it to 0, matching dyld (the
/// Swift runtime probes weak symbols by address).
#[allow(clippy::too_many_arguments)]
fn resolve_import(
    graph: &ExportGraph,
    deps: &[String],
    self_name: &str,
    core: &mut BridgeCore,
    state: &mut HleState,
    bulk_bound: &mut Vec<String>,
    bulk_seen: &mut HashSet<String>,
    shipped_bound: &mut HashSet<String>,
    system_bound: &mut HashSet<String>,
    system_names: &HashSet<String>,
    name: &str,
    ordinal: i64,
    weak: bool,
) -> Option<u64> {
    if let Some((address, image)) = graph_resolve(graph, deps, self_name, name, ordinal) {
        if system_names.contains(&image) {
            system_bound.insert(name.to_string());
        } else {
            shipped_bound.insert(name.to_string());
        }
        return Some(address);
    }
    resolve_hle_or_bulk(core, state, bulk_bound, bulk_seen, name, weak)
}

/// The post-graph tail of import resolution: HLE
/// implementations, then bulk stubs (weak imports bind 0).
/// The prebind fast path calls this directly for binds the
/// manifest proves the graph misses.
fn resolve_hle_or_bulk(
    core: &mut BridgeCore,
    state: &mut HleState,
    bulk_bound: &mut Vec<String>,
    bulk_seen: &mut HashSet<String>,
    name: &str,
    weak: bool,
) -> Option<u64> {
    if let Some(address) = resolve_hle_symbol(core, state, name) {
        return Some(address);
    }
    if weak {
        return None;
    }
    None.or_else(|| {
        if bulk_seen.insert(name.to_string()) {
            bulk_bound.push(name.to_string());
        }
        // The registry says what the symbol is: a data
        // constant binds to a zeroed slot so guest reads
        // see a nil/empty value; a function (or an unknown
        // name) binds to a recording trap stub.
        match api_registry::symbol_kind(name) {
            Some(api_registry::ApiKind::Constant) => Some(core.bulk_data_addr(name)),
            _ => Some(core.bulk_stub_addr(name)),
        }
    })
}

/// Apply an image's fixups (chained or classic dyld-info)
/// with the shared import resolver. Both fixup layers
/// surface the import's library ordinal and weak flag, so
/// chained binds resolve two-level like classic binds and
/// unresolved weak imports bind to 0.
#[allow(clippy::too_many_arguments)]
fn apply_image_fixups(
    image: &macho_parser::MachOImage,
    file: &[u8],
    slide: u64,
    graph: &ExportGraph,
    deps: &[String],
    self_name: &str,
    core_cell: &RefCell<&mut BridgeCore>,
    state: &Rc<RefCell<HleState>>,
    bulk_cell: &RefCell<&mut Vec<String>>,
    bulk_seen_cell: &RefCell<&mut HashSet<String>>,
    shipped_cell: &RefCell<&mut HashSet<String>>,
    system_cell: &RefCell<&mut HashSet<String>>,
    system_names: &HashSet<String>,
) -> Result<(Vec<u8>, usize, Vec<String>), BridgeError> {
    // Bind slots repeat imports (every GOT entry and data
    // bind for one symbol re-resolves it). Resolution is a
    // pure function of (name, ordinal, weak) within one
    // image's deps, and its side effects (bound sets, stub
    // slots, class registration) are idempotent, so cache
    // per image: name -> [(ordinal, weak, address)].
    let cache: RefCell<HashMap<String, Vec<(i64, bool, Option<u64>)>>> =
        RefCell::new(HashMap::new());
    let resolver = |name: &str, ordinal: i64, weak: bool| -> Option<u64> {
        if let Some(entries) = cache.borrow().get(name) {
            if let Some(&(_, _, address)) =
                entries.iter().find(|(o, w, _)| *o == ordinal && *w == weak)
            {
                return address;
            }
        }
        let mut core = core_cell.borrow_mut();
        let mut state = state.borrow_mut();
        let mut bulk = bulk_cell.borrow_mut();
        let mut bulk_seen = bulk_seen_cell.borrow_mut();
        let mut shipped = shipped_cell.borrow_mut();
        let mut system = system_cell.borrow_mut();
        let address = resolve_import(
            graph,
            deps,
            self_name,
            &mut core,
            &mut state,
            &mut bulk,
            &mut bulk_seen,
            &mut shipped,
            &mut system,
            system_names,
            name,
            ordinal,
            weak,
        );
        cache
            .borrow_mut()
            .entry(name.to_string())
            .or_default()
            .push((ordinal, weak, address));
        address
    };
    if image.chained_fixups.is_some() {
        // prepare_image_for_host signs authenticated fixups
        // on a PAuth host; on a host without FEAT_PAuth it
        // stores them unsigned and rewrites the PAC
        // instructions in the staged bytes to plain forms.
        let prepared = prepare_image_for_host(image, file, slide, &resolver).map_err(|e| {
            BridgeError::Dispatch(format!("chained fixups in {self_name}: {e}"))
        })?;
        Ok((prepared.bytes, prepared.fixups.len(), Vec::new()))
    } else {
        let (mut patched, report) = apply_dyld_info_fixups(image, file, slide, &resolver)
            .map_err(|e| BridgeError::Dispatch(format!("dyld bind: {e}")))?;
        // Classic fixups carry no authentication, but arm64e
        // code still holds PAC instructions; rewrite them on
        // a no-PAuth host the same way.
        if !guest_memory::pac::host_has_pauth() {
            nopauth::rewrite_image_nopauth(image, &mut patched).map_err(|e| {
                BridgeError::Dispatch(format!("no-PAuth rewrite in {self_name}: {e}"))
            })?;
        }
        Ok((patched, report.bound_symbols.len(), report.unresolved.clone()))
    }
}

/// Outcome of one prebind packaging run.
#[derive(Debug, Clone)]
pub struct PrebindBuildReport {
    pub images: usize,
    pub prebound_slots: usize,
    pub remaining_binds: usize,
    pub rebase_slots: usize,
}

/// Sentinel base for binds left to launch during prebind
/// packaging: the recording resolver returns
/// `SENTINEL + call_index * SENTINEL_STEP`, so the value the
/// fixup applier writes reveals the slot's total addend
/// (import addend plus slot addend) by subtraction.
const PREBIND_SENTINEL: u64 = 0x6000_0000_0000_0000;
const PREBIND_SENTINEL_STEP: u64 = 0x10_0000;

#[derive(Clone, Copy, PartialEq)]
enum PrebindOutcome {
    /// Two-level or self hit inside the system graph.
    Prebound(u64),
    /// Flat lookup hit inside the system graph (flat bind
    /// or two-level miss). Written offline; launch rewrites
    /// the slot only when a shipped image defines the symbol.
    Flatbound(u64),
    /// Left for launch (HLE, bulk, main-executable, or
    /// unresolved territory).
    Remaining,
}

struct PrebindCall {
    name: String,
    ordinal: i64,
    weak: bool,
    outcome: PrebindOutcome,
}

/// Package a prebound variant of the guest system image at
/// `root` (directory layout): every system dylib rebased at
/// its fixed slide with intra-system two-level binds
/// resolved, written under `prebound/<label>`, plus
/// `prebind-manifest.txt` recording the binds left for
/// launch. Runs the same discovery, slide assignment, and
/// fixup machinery as launch, so the packaged result binds
/// identically to the classic path. EROFS roots are refused:
/// prebind runs before packing.
pub fn build_prebind_image(root: &std::path::Path) -> Result<PrebindBuildReport, BridgeError> {
    if root.is_file() {
        return Err(BridgeError::Dispatch(
            "prebind needs a directory-layout system image".into(),
        ));
    }
    let (images, _skipped) = discover_system_images(root)?;
    let mut graph = ExportGraph::new();
    let mut exports_by_name: HashMap<String, ImageExports> = HashMap::new();
    for shipped in &images {
        let exports = ImageExports::from_image(&shipped.file, &shipped.image, shipped.slide)
            .map_err(|e| {
                BridgeError::Dispatch(format!("exports {}: {e}", shipped.install_name))
            })?;
        graph.add_image(&shipped.install_name, exports.clone());
        exports_by_name.insert(shipped.install_name.clone(), exports);
    }
    // Reexport entry names per image and across the system
    // graph: a remaining bind may skip launch graph
    // resolution only when no reexport hop could carry it
    // into a shipped image.
    let reexport_names = |exports: &ImageExports| -> HashSet<String> {
        exports
            .entries()
            .iter()
            .filter(|entry| entry.is_reexport())
            .map(|entry| entry.name.clone())
            .collect()
    };
    let flat_reexports: HashSet<String> = exports_by_name
        .values()
        .flat_map(|exports| reexport_names(exports))
        .collect();
    let mut manifest = crate::prebind::PrebindManifest { images: Vec::new() };
    let mut report = PrebindBuildReport {
        images: 0,
        prebound_slots: 0,
        remaining_binds: 0,
        rebase_slots: 0,
    };
    for shipped in &images {
        let deps: Vec<String> = shipped
            .image
            .dependencies
            .iter()
            .map(|dep| dep.name.clone())
            .collect();
        let calls: RefCell<Vec<PrebindCall>> = RefCell::new(Vec::new());
        let graph_addr = |resolution: GraphResolution| -> Option<u64> {
            match resolution {
                GraphResolution::Defined { address, .. } => Some(address),
                GraphResolution::StubAndResolver { stub, .. } => Some(stub),
                GraphResolution::Unresolved { .. } => None,
            }
        };
        let resolver = |name: &str, ordinal: i64, weak: bool| -> Option<u64> {
            // Mirror graph_resolve's routes against the
            // system-only graph: two-level and self hits
            // prebind outright; flat routes (flat binds and
            // two-level misses) prebind as flatbound, which
            // launch re-checks against shipped definitions.
            let outcome = if ordinal > 0 {
                match deps
                    .get((ordinal - 1) as usize)
                    .and_then(|dep| graph_addr(graph.resolve_in(dep, name)))
                {
                    Some(address) => PrebindOutcome::Prebound(address),
                    None => match graph_addr(graph.resolve_flat(name)) {
                        Some(address) => PrebindOutcome::Flatbound(address),
                        None => PrebindOutcome::Remaining,
                    },
                }
            } else if ordinal == 0 {
                match graph_addr(graph.resolve_in(&shipped.install_name, name)) {
                    Some(address) => PrebindOutcome::Prebound(address),
                    None => PrebindOutcome::Remaining,
                }
            } else if ordinal == -2 || ordinal == -3 {
                match graph_addr(graph.resolve_flat(name)) {
                    Some(address) => PrebindOutcome::Flatbound(address),
                    None => PrebindOutcome::Remaining,
                }
            } else {
                PrebindOutcome::Remaining
            };
            let mut calls = calls.borrow_mut();
            let index = calls.len() as u64;
            calls.push(PrebindCall {
                name: name.to_string(),
                ordinal,
                weak,
                outcome,
            });
            Some(match outcome {
                PrebindOutcome::Prebound(address) | PrebindOutcome::Flatbound(address) => address,
                PrebindOutcome::Remaining => PREBIND_SENTINEL + index * PREBIND_SENTINEL_STEP,
            })
        };
        let chained = shipped.image.chained_fixups.is_some();
        // (file offset, is_bind, value written) per applied slot.
        let (patched, slots): (Vec<u8>, Vec<(u64, bool, u64)>) = if chained {
            let (patched, applied) =
                apply_fixups_to_file(&shipped.image, &shipped.file, shipped.slide, &resolver)
                    .map_err(|e| {
                        BridgeError::Dispatch(format!("prebind {}: {e}", shipped.install_name))
                    })?;
            let slots = applied
                .iter()
                .map(|f| (f.offset, f.kind == dyld_compat::FixupKind::Bind, f.value))
                .collect();
            (patched, slots)
        } else {
            let (patched, classic) =
                apply_dyld_info_fixups(&shipped.image, &shipped.file, shipped.slide, &resolver)
                    .map_err(|e| {
                        BridgeError::Dispatch(format!("prebind {}: {e}", shipped.install_name))
                    })?;
            let slots = classic
                .applied
                .iter()
                .map(|f| {
                    (
                        f.file_offset,
                        f.kind == dyld_compat::FixupKind::Bind,
                        f.value,
                    )
                })
                .collect();
            (patched, slots)
        };
        let calls = calls.into_inner();
        let bind_slots: Vec<&(u64, bool, u64)> = slots.iter().filter(|s| s.1).collect();
        if bind_slots.len() != calls.len() {
            return Err(BridgeError::Dispatch(format!(
                "prebind {}: {} bind slots but {} resolver calls",
                shipped.install_name,
                bind_slots.len(),
                calls.len()
            )));
        }
        let mut prebound_symbols: Vec<String> = Vec::new();
        let mut flatbinds: Vec<crate::prebind::PrebindBind> = Vec::new();
        let mut binds: Vec<crate::prebind::PrebindBind> = Vec::new();
        let mut prebound_slots = 0usize;
        for (index, (call, slot)) in calls.iter().zip(bind_slots.iter()).enumerate() {
            match call.outcome {
                PrebindOutcome::Prebound(_) => {
                    prebound_slots += 1;
                    if !prebound_symbols.contains(&call.name) {
                        prebound_symbols.push(call.name.clone());
                    }
                }
                PrebindOutcome::Flatbound(address) => {
                    prebound_slots += 1;
                    if !prebound_symbols.contains(&call.name) {
                        prebound_symbols.push(call.name.clone());
                    }
                    flatbinds.push(crate::prebind::PrebindBind {
                        offset: slot.0,
                        addend: slot.2.wrapping_sub(address) as i64,
                        unresolved_value: if chained {
                            slot.2.wrapping_sub(address)
                        } else {
                            0
                        },
                        ordinal: call.ordinal,
                        weak: call.weak,
                        skip_graph: false,
                        symbol: call.name.clone(),
                    });
                }
                PrebindOutcome::Remaining => {
                    let sentinel = PREBIND_SENTINEL + index as u64 * PREBIND_SENTINEL_STEP;
                    let addend = slot.2.wrapping_sub(sentinel) as i64;
                    let skip_graph = if call.ordinal == -1 || call.ordinal == 0 {
                        true
                    } else if call.ordinal > 0 {
                        let dep_reexports = deps
                            .get((call.ordinal - 1) as usize)
                            .and_then(|dep| {
                                exports_by_name.get(dep).or_else(|| {
                                    let base = dep.rsplit('/').next().unwrap_or(dep);
                                    exports_by_name.iter().find_map(|(name, exports)| {
                                        (name.rsplit('/').next().unwrap_or(name) == base)
                                            .then_some(exports)
                                    })
                                })
                            })
                            .map(|exports| reexport_names(exports).contains(&call.name))
                            .unwrap_or(false);
                        !dep_reexports && !flat_reexports.contains(&call.name)
                    } else {
                        !flat_reexports.contains(&call.name)
                    };
                    binds.push(crate::prebind::PrebindBind {
                        offset: slot.0,
                        addend,
                        unresolved_value: if chained { addend as u64 } else { 0 },
                        ordinal: call.ordinal,
                        weak: call.weak,
                        skip_graph,
                        symbol: call.name.clone(),
                    });
                }
            }
        }
        report.prebound_slots += prebound_slots;
        report.remaining_binds += binds.len();
        report.rebase_slots += slots.iter().filter(|s| !s.1).count();
        let patched_path = root
            .join(crate::prebind::PREBOUND_PREFIX)
            .join(&shipped.label);
        if let Some(parent) = patched_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BridgeError::Dispatch(format!("prebind mkdir {}: {e}", parent.display()))
            })?;
        }
        std::fs::write(&patched_path, &patched).map_err(|e| {
            BridgeError::Dispatch(format!("prebind write {}: {e}", patched_path.display()))
        })?;
        let exports = exports_by_name
            .get(&shipped.install_name)
            .map(|e| e.entries().to_vec())
            .unwrap_or_default();
        manifest.images.push(crate::prebind::PrebindImage {
            label: shipped.label.clone(),
            install_name: shipped.install_name.clone(),
            slide: shipped.slide,
            orig_sha256: crate::prebind::sha256_hex(&shipped.file),
            patched_sha256: crate::prebind::sha256_hex(&patched),
            dependencies: deps,
            exports,
            prebound_slots,
            prebound_symbols,
            flatbinds,
            binds,
        });
        report.images += 1;
    }
    let manifest_path = root.join(crate::prebind::MANIFEST_NAME);
    std::fs::write(
        &manifest_path,
        crate::prebind::serialize_manifest(&manifest),
    )
    .map_err(|e| BridgeError::Dispatch(format!("prebind manifest: {e}")))?;
    Ok(report)
}

/// Load and verify the prebind manifest for the discovered
/// system images. Returns the manifest plus patched bytes
/// keyed by install name, or `None` when the image carries
/// no manifest or verification fails (the classic bind path
/// then runs unchanged). Every surviving system image must
/// match its manifest entry on label, slide, and original
/// SHA-256; manifest entries for shadowed images are
/// ignored.
fn load_prebind(
    root: &std::path::Path,
    system_images: &[&ShippedImage],
) -> Option<(
    crate::prebind::PrebindManifest,
    HashMap<String, Vec<u8>>,
)> {
    let manifest_bytes = crate::guest_image::read_image_file(root, crate::prebind::MANIFEST_NAME)?;
    let manifest = crate::prebind::parse_manifest(&String::from_utf8_lossy(&manifest_bytes))?;
    // Exact set match: a shadowed system image (a shipped
    // image with the same install name) would leave prebound
    // slots pointing at the shadowed copy's addresses, so
    // any set difference falls back to the classic path.
    if manifest.images.len() != system_images.len() {
        return None;
    }
    let mut patched_by_name: HashMap<String, Vec<u8>> = HashMap::new();
    for shipped in system_images {
        let entry = manifest.image(&shipped.install_name)?;
        if entry.label != shipped.label || entry.slide != shipped.slide {
            return None;
        }
        if entry.orig_sha256 != crate::prebind::sha256_hex(&shipped.file) {
            return None;
        }
        let patched = crate::guest_image::read_image_file(
            root,
            &format!("{}{}", crate::prebind::PREBOUND_PREFIX, entry.label),
        )?;
        if entry.patched_sha256 != crate::prebind::sha256_hex(&patched) {
            return None;
        }
        patched_by_name.insert(shipped.install_name.clone(), patched);
    }
    Some((manifest, patched_by_name))
}

/// Launch a real IPA: bind its imports to HLE stubs, map it at
/// its guest addresses, register its classes, run its
/// initializers, and enter `main` with the direct bridge active.
pub fn launch_real_ipa(ipa: &[u8]) -> Result<RealLaunchReport, BridgeError> {
    Ok(launch_real_ipa_session(ipa)?.report().clone())
}

/// Launch a real IPA against a guest system image directory
/// and return the report. See
/// `launch_real_ipa_session_with_system`.
pub fn launch_real_ipa_with_system(
    ipa: &[u8],
    system_root: &std::path::Path,
) -> Result<RealLaunchReport, BridgeError> {
    Ok(launch_real_ipa_session_with_system(ipa, Some(system_root))?
        .report()
        .clone())
}

/// Launch a real IPA and keep the guest app alive: the
/// session renders the guest window and injects touches.

// --- Touch orchestration and guest drawRect: delivery ---

/// Advance the logical touch clock one frame and sync the
/// host clock.
fn touch_clock_advance(state: &mut HleState) -> u64 {
    state.clock_ms += 16;
    state.uikit.wave2.clock_ms = state.clock_ms;
    state.clock_ms
}

/// The hit view and its ancestors, frontmost first.
fn view_chain(state: &HleState, view: uikit::ViewId) -> Vec<uikit::ViewId> {
    let mut chain = Vec::new();
    let mut current = Some(view);
    while let Some(id) = current {
        chain.push(id);
        current = state.uikit.views.get(&id).and_then(|v| v.superview);
    }
    chain
}

fn is_control_view(state: &HleState, view: uikit::ViewId) -> bool {
    let w = &state.uikit.wave2;
    w.control_ext.contains_key(&view)
        || state.uikit.buttons.contains_key(&view)
        || w.switch_ext.contains_key(&view)
        || w.slider_ext.contains_key(&view)
        || w.stepper_ext.contains_key(&view)
        || w.segmented_ext.contains_key(&view)
        || w.page_ext.contains_key(&view)
        || w.picker_ext.contains_key(&view)
        || w.text_field_ext.contains_key(&view)
        || w.text_view_ext.contains_key(&view)
        || w.search_bar_ext.contains_key(&view)
        || w.refresh_ext.contains_key(&view)
}

fn is_scroll_view(state: &HleState, view: uikit::ViewId) -> bool {
    let w = &state.uikit.wave2;
    w.scroll_ext.contains_key(&view)
        || state.uikit.scroll_views.contains_key(&view)
        || w.table_ext.contains_key(&view)
        || w.collection_ext.contains_key(&view)
}

/// Content size for scroll clamping: the lib scroll model,
/// or the table's computed height.
fn scroll_content_size(state: &HleState, view: uikit::ViewId) -> coregraphics::CGSize {
    if let Some(scroll) = state.uikit.scroll_views.get(&view) {
        if scroll.content_size.width > 0.0 || scroll.content_size.height > 0.0 {
            return scroll.content_size;
        }
    }
    if let Some(te) = state.uikit.wave2.table_ext.get(&view) {
        let mut height = 0.0f32;
        for (section, count) in te.counts.iter().enumerate() {
            height += uikit::wave2::controls::table_header_height(&state.uikit, view, section);
            for row in 0..*count {
                height += uikit::wave2::controls::table_row_height(&state.uikit, view, section, row);
            }
            height += uikit::wave2::controls::table_footer_height(&state.uikit, view, section);
        }
        let width = state
            .uikit
            .views
            .get(&view)
            .map(|v| v.frame.width())
            .unwrap_or(0.0);
        return coregraphics::CGSize::new(width, height);
    }
    coregraphics::CGSize::new(0.0, 0.0)
}

fn scroll_offset(state: &HleState, view: uikit::ViewId) -> (f32, f32) {
    state
        .uikit
        .scroll_views
        .get(&view)
        .map(|s| (s.content_offset.x, s.content_offset.y))
        .unwrap_or((0.0, 0.0))
}

fn set_scroll_offset(state: &mut HleState, view: uikit::ViewId, offset: (f32, f32)) {
    let viewport = state
        .uikit
        .views
        .get(&view)
        .map(|v| coregraphics::CGSize::new(v.frame.width(), v.frame.height()))
        .unwrap_or(coregraphics::CGSize::new(0.0, 0.0));
    let content = scroll_content_size(state, view);
    let insets = state
        .uikit
        .wave2
        .scroll_ext
        .get(&view)
        .map(|e| e.content_inset)
        .unwrap_or((0.0, 0.0, 0.0, 0.0));
    let refreshing = state
        .uikit
        .wave2
        .scroll_ext
        .get(&view)
        .and_then(|e| e.refresh_control)
        .and_then(|rc| state.uikit.wave2.refresh_ext.get(&rc))
        .map(|r| r.refreshing)
        .unwrap_or(false);
    let top_inset = insets.0 + if refreshing { 60.0 } else { 0.0 };
    let max_x = (content.width - viewport.width).max(0.0) + insets.3;
    let max_y = (content.height - viewport.height).max(0.0) + insets.2;
    let bounces = state
        .uikit
        .wave2
        .scroll_ext
        .get(&view)
        .map(|e| e.bounces)
        .unwrap_or(true);
    let (min_x, min_y) = if bounces {
        (-insets.1 - 120.0, -top_inset - 120.0)
    } else {
        (-insets.1, -top_inset)
    };
    let clamped = (
        offset.0.clamp(min_x, max_x.max(min_x)),
        offset.1.clamp(min_y, max_y.max(min_y)),
    );
    let changed = scroll_offset(state, view) != clamped;
    if let Some(scroll) = state.uikit.scroll_views.get_mut(&view) {
        scroll.content_offset = coregraphics::CGPoint::new(clamped.0, clamped.1);
    }
    if changed {
        state
            .uikit
            .wave2
            .pending_events
            .push(uikit::wave2::Wave2Event::ScrollDidScroll { view });
    }
}

/// Whether any gesture on the chain has begun and cancels
/// touches in its view.
fn gesture_cancels_control(state: &HleState, chain: &[uikit::ViewId]) -> bool {
    for view in chain {
        for handle in state.uikit.view_ext(*view).gestures {
            let key = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get(&key) {
                if ext.cancels_touches && (ext.state == 2 || ext.state == 3) {
                    return true;
                }
            }
        }
    }
    false
}

/// Build the UITouch/UIEvent pair for one touch phase and
/// deliver touchesBegan/Moved/Ended/Cancelled to the first
/// guest responder that implements it.
fn deliver_touch_responder(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    chain: &[uikit::ViewId],
    selector: &str,
    phase: i64,
    point: (f32, f32),
    touch_handle: u64,
) {
    let (set_addr, event_addr) = {
        let mut state = cell.borrow_mut();
        let now_ms = state.clock_ms;
        let hit = chain.first().copied();
        let previous = state
            .uikit
            .wave2
            .touches
            .get(&touch_handle)
            .map(|t| t.location)
            .unwrap_or(point);
        state.uikit.wave2.touches.insert(
            touch_handle,
            uikit::wave2::TouchState {
                phase,
                tap_count: 1,
                timestamp: now_ms as f64 / 1000.0,
                view: hit,
                window: hit,
                location: point,
                previous_location: previous,
                touch_type: 0,
                major_radius: 10.0,
                gesture_handles: Vec::new(),
            },
        );
        let event_handle = state
            .uikit
            .wave2
            .events
            .keys()
            .max()
            .map(|k| k + 1)
            .unwrap_or(0x7100_0000);
        state.uikit.wave2.events.insert(
            event_handle,
            uikit::wave2::EventState {
                event_type: 0,
                subtype: 0,
                timestamp: now_ms as f64 / 1000.0,
                touch_handles: vec![touch_handle],
                press_handles: Vec::new(),
                button_mask: 0,
                modifier_flags: 0,
            },
        );
        let touch_addr = core.object_addr_for("UITouch", touch_handle);
        let event_addr = core.object_addr_for("UIEvent", event_handle);
        let touch_id = state.foundation.external_object(touch_addr, "UITouch");
        let set_addr = match state.foundation.send_class_message(
            "NSSet",
            "setWithObject:",
            &[FoundationValue::Object(touch_id)],
        ) {
            Ok(FoundationValue::Object(set_id)) => state.addr_of(core, set_id),
            _ => 0,
        };
        (set_addr, event_addr)
    };
    if set_addr == 0 {
        return;
    }
    // Responder chain: guest views up the chain, then the
    // owning guest controller, then the app delegate.
    let mut candidates: Vec<u64> = Vec::new();
    {
        let state = cell.borrow();
        for view in chain {
            if let Some(addr) = state
                .guest_views
                .iter()
                .find(|(_, h)| **h == view.0 as u64)
                .map(|(addr, _)| *addr)
            {
                candidates.push(addr);
            }
        }
        for view in chain {
            if let Some(cid) = state
                .uikit
                .controllers
                .iter()
                .find(|(_, c)| c.view == Some(*view))
                .map(|(cid, _)| *cid)
            {
                if let Some(addr) = state
                    .guest_controllers
                    .iter()
                    .find(|(_, h)| **h == cid.0 as u64)
                    .map(|(addr, _)| *addr)
                {
                    candidates.push(addr);
                }
            }
        }
        if state.app_delegate_addr != 0 {
            candidates.push(state.app_delegate_addr);
        }
    }
    for addr in candidates {
        let implements = match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
                core.guest_imp(&class, selector, false).is_some()
            }
            _ => false,
        };
        if implements {
            let _ = guest_call_full(cell, core, addr, selector, &[set_addr, event_addr], &[]);
            return;
        }
    }
}

/// Delegate gate: true when the delegate does not implement
/// the selector or returns nonzero.
fn delegate_gate(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    delegate_raw: u64,
    selector: &str,
    int_args: &[u64],
) -> bool {
    if delegate_raw == 0 {
        return true;
    }
    let addr = {
        let state = cell.borrow();
        raw_ref_addr(&state, core, delegate_raw)
    };
    if addr == 0 {
        return true;
    }
    let implements = match core.resolve_receiver(addr) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
            core.guest_imp(&class, selector, false).is_some()
        }
        _ => false,
    };
    if !implements {
        return true;
    }
    match guest_call_full(cell, core, addr, selector, int_args, &[]) {
        Ok(MsgSendResult::Value(v)) => v != 0,
        Ok(_) => true,
        Err(_) => true,
    }
}

fn view_addr(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId) -> u64 {
    let state = cell.borrow();
    addr_for_handle(&state, core, view.0 as u64)
}

/// Make a text field or text view first responder with
/// delegate gates. Returns true when editing began.
fn focus_text_input(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
) -> bool {
    let (is_field, delegate) = {
        let state = cell.borrow();
        if let Some(tf) = state.uikit.wave2.text_field_ext.get(&view) {
            (true, tf.delegate)
        } else if let Some(tv) = state.uikit.wave2.text_view_ext.get(&view) {
            (false, tv.delegate)
        } else {
            return false;
        }
    };
    let addr = view_addr(cell, core, view);
    let begin_selector = if is_field {
        "textFieldShouldBeginEditing:"
    } else {
        "textViewShouldBeginEditing:"
    };
    if !delegate_gate(cell, core, delegate, begin_selector, &[addr]) {
        return false;
    }
    // Resign the previous responder with its gate.
    let previous = cell.borrow().uikit.first_responder;
    if let Some(prev) = previous {
        if prev != view {
            let (prev_field, prev_delegate) = {
                let state = cell.borrow();
                if let Some(tf) = state.uikit.wave2.text_field_ext.get(&prev) {
                    (true, tf.delegate)
                } else if let Some(tv) = state.uikit.wave2.text_view_ext.get(&prev) {
                    (false, tv.delegate)
                } else {
                    (true, 0)
                }
            };
            let prev_addr = view_addr(cell, core, prev);
            let end_selector = if prev_field {
                "textFieldShouldEndEditing:"
            } else {
                "textViewShouldEndEditing:"
            };
            if !delegate_gate(cell, core, prev_delegate, end_selector, &[prev_addr]) {
                return false;
            }
            resign_text_input(cell, core, prev);
        }
    }
    {
        let mut state = cell.borrow_mut();
        if is_field {
            let _ = state.uikit.become_first_responder(view);
        } else {
            state.uikit.first_responder = Some(view);
            state
                .uikit
                .show_keyboard(CGRect::new(0.0, 544.0, 390.0, 300.0));
        }
        state.uikit.wave2.pending_events.push(if is_field {
            uikit::wave2::Wave2Event::TextFieldDidBegin { view }
        } else {
            uikit::wave2::Wave2Event::TextViewDidBegin { view }
        });
    }
    true
}

fn resign_text_input(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId) {
    let _ = core;
    let mut state = cell.borrow_mut();
    let is_field = state.uikit.wave2.text_field_ext.contains_key(&view);
    if is_field {
        let _ = state.uikit.resign_first_responder(view);
    } else if state.uikit.first_responder == Some(view) {
        state.uikit.first_responder = None;
        state.uikit.hide_keyboard();
    }
    state.uikit.wave2.pending_events.push(if is_field {
        uikit::wave2::Wave2Event::TextFieldDidEnd { view }
    } else {
        uikit::wave2::Wave2Event::TextViewDidEnd { view }
    });
}

/// The guest view address mirroring a host view, when the
/// view is guest-backed.
fn guest_addr_for_view(state: &HleState, view: uikit::ViewId) -> Option<u64> {
    state
        .guest_views
        .iter()
        .find(|(_, handle)| **handle == view.0 as u64)
        .map(|(addr, _)| *addr)
}

/// Push host interaction state into a guest view's ivars
/// before guest code observes it. The host touch, keyboard,
/// and tick pipelines own live control state; the guest
/// object is the app's source of truth, so every fired
/// action and delegate callback syncs first.
fn sync_guest_view_state(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId) {
    let guest_addr = {
        let state = cell.borrow();
        match guest_addr_for_view(&state, view) {
            Some(addr) => addr,
            None => return,
        }
    };
    let mut calls: Vec<(&'static str, Vec<u64>, Vec<f64>)> = Vec::new();
    {
        let mut state = cell.borrow_mut();
        let wave2 = &state.uikit.wave2;
        if let Some(control) = wave2.control_ext.get(&view) {
            calls.push((
                "gu_syncControlState:highlighted:touchInside:tracking:",
                vec![
                    u64::from(control.selected),
                    u64::from(control.highlighted),
                    u64::from(control.touch_inside),
                    u64::from(control.tracking),
                ],
                Vec::new(),
            ));
        }
        if let Some(switch) = wave2.switch_ext.get(&view) {
            calls.push(("gu_syncOn:", vec![u64::from(switch.on)], Vec::new()));
        }
        if let Some(slider) = wave2.slider_ext.get(&view) {
            calls.push(("gu_syncValue:", Vec::new(), vec![f64::from(slider.value)]));
        }
        if let Some(stepper) = wave2.stepper_ext.get(&view) {
            calls.push(("gu_syncValue:", Vec::new(), vec![stepper.value]));
        }
        if let Some(segmented) = wave2.segmented_ext.get(&view) {
            calls.push((
                "gu_syncSelected:",
                vec![segmented.selected as u64],
                Vec::new(),
            ));
        }
        if let Some(progress) = wave2.progress_ext.get(&view) {
            calls.push((
                "gu_syncProgress:",
                Vec::new(),
                vec![f64::from(progress.progress)],
            ));
        }
        if let Some(indicator) = wave2.indicator_ext.get(&view) {
            calls.push((
                "gu_syncAnimating:",
                vec![u64::from(indicator.animating)],
                Vec::new(),
            ));
        }
        let editing = state.uikit.first_responder == Some(view);
        let text_state = if let Some(field) = wave2.text_field_ext.get(&view) {
            Some((field.text.clone(), field.selected_range))
        } else {
            wave2
                .text_view_ext
                .get(&view)
                .map(|tv| (tv.text.clone(), tv.selected_range))
        };
        if let Some(scroll) = state.uikit.scroll_views.get(&view) {
            let ext = wave2.scroll_ext.get(&view);
            let (dragging, decelerating, tracking, zoom) = match ext {
                Some(ext) => (ext.dragging, ext.decelerating, ext.tracking, ext.zoom),
                None => (false, false, false, 1.0),
            };
            calls.push((
                "gu_syncScrollOffsetX:y:dragging:decelerating:tracking:zoomScale:",
                vec![
                    u64::from(dragging),
                    u64::from(decelerating),
                    u64::from(tracking),
                ],
                vec![
                    f64::from(scroll.content_offset.x),
                    f64::from(scroll.content_offset.y),
                    f64::from(zoom),
                ],
            ));
        }
        if let Some(picker) = wave2.picker_ext.get(&view) {
            for (component, selected) in picker.selected.iter().enumerate() {
                calls.push((
                    "gu_syncPickerRow:component:",
                    vec![*selected as u64, component as u64],
                    Vec::new(),
                ));
            }
        }
        // After the last wave2 borrow: nsstring mutates state.
        if let Some((text, range)) = text_state {
            let id = state.foundation.nsstring(&text);
            let text_addr = state.addr_of(core, id);
            calls.push((
                "gu_syncText:rangeLocation:rangeLength:editing:",
                vec![
                    text_addr,
                    range.0 as u64,
                    range.1 as u64,
                    u64::from(editing),
                ],
                Vec::new(),
            ));
        }
    }
    for (selector, ints, floats) in calls {
        let _ = guest_call_full(cell, core, guest_addr, selector, &ints, &floats);
    }
}

/// The view a pending event concerns, for state sync.
fn event_view(event: &uikit::wave2::Wave2Event) -> Option<uikit::ViewId> {
    use uikit::wave2::Wave2Event as E;
    match event {
        E::ScrollDidScroll { view }
        | E::ScrollWillBeginDragging { view }
        | E::ScrollDidEndDragging { view, .. }
        | E::ScrollDidEndDecelerating { view }
        | E::ScrollDidZoom { view }
        | E::ScrollWillBeginZooming { view }
        | E::ScrollDidEndZooming { view, .. }
        | E::TableDidSelect { view, .. }
        | E::TableDidDeselect { view, .. }
        | E::TableWillDisplayCell { view, .. }
        | E::TableDidEndDisplayingCell { view, .. }
        | E::CollectionDidSelect { view, .. }
        | E::CollectionDidDeselect { view, .. }
        | E::CollectionWillDisplayCell { view, .. }
        | E::CollectionDidEndDisplayingCell { view, .. }
        | E::PickerDidSelect { view, .. }
        | E::LayoutSubviews { view }
        | E::TraitChanged { view }
        | E::TintChanged { view }
        | E::TextFieldDidBegin { view }
        | E::TextFieldDidEnd { view }
        | E::TextFieldDidChange { view }
        | E::TextViewDidBegin { view }
        | E::TextViewDidEnd { view }
        | E::TextViewDidChange { view }
        | E::DidAddSubview { view, .. }
        | E::WillRemoveSubview { view, .. }
        | E::WillMoveToSuperview { view, .. }
        | E::DidMoveToSuperview { view }
        | E::WillMoveToWindow { view, .. }
        | E::DidMoveToWindow { view }
        | E::ReloadTable { view }
        | E::ReloadCollection { view }
        | E::ReloadPicker { view } => Some(*view),
        E::Action { sender, .. } => Some(*sender),
        E::SearchTextChanged { bar }
        | E::SearchButtonClicked { bar }
        | E::SearchCancelClicked { bar }
        | E::SearchScopeChanged { bar } => Some(*bar),
        _ => None,
    }
}

/// Guest `becomeFirstResponder` on a text input: run the
/// host focus path (delegate gates, keyboard) and sync the
/// guest editing state.
pub(crate) fn guest_text_focus(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    guest_addr: u64,
) -> bool {
    let view = {
        let state = cell.borrow();
        match state.guest_views.get(&guest_addr).copied() {
            Some(handle) => uikit::ViewId(handle as u32),
            None => return false,
        }
    };
    let focused = focus_text_input(cell, core, view);
    drain_uikit_pending(cell, core);
    sync_guest_view_state(cell, core, view);
    focused
}

/// Guest `resignFirstResponder` on a text input: apply the
/// shouldEnd gate, resign, and sync the guest state.
pub(crate) fn guest_text_resign(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    guest_addr: u64,
) -> bool {
    let view = {
        let state = cell.borrow();
        match state.guest_views.get(&guest_addr).copied() {
            Some(handle) => uikit::ViewId(handle as u32),
            None => return false,
        }
    };
    if cell.borrow().uikit.first_responder != Some(view) {
        return false;
    }
    let (is_field, delegate) = {
        let state = cell.borrow();
        if let Some(tf) = state.uikit.wave2.text_field_ext.get(&view) {
            (true, tf.delegate)
        } else if let Some(tv) = state.uikit.wave2.text_view_ext.get(&view) {
            (false, tv.delegate)
        } else {
            return false;
        }
    };
    let addr = view_addr(cell, core, view);
    let end_selector = if is_field {
        "textFieldShouldEndEditing:"
    } else {
        "textViewShouldEndEditing:"
    };
    if !delegate_gate(cell, core, delegate, end_selector, &[addr]) {
        return false;
    }
    resign_text_input(cell, core, view);
    drain_uikit_pending(cell, core);
    sync_guest_view_state(cell, core, view);
    true
}

/// The bar tap at a point, when the hit view is a bar.
enum BarTap {
    NavBack(uikit::NavigationControllerId),
    BarItem(u64),
    TabItem(uikit::TabBarControllerId, usize),
}

fn bar_tap_of(state: &HleState, view: uikit::ViewId, point: (f32, f32)) -> Option<BarTap> {
    // Lay out from the window backing view so the bar frame
    // is in window coordinates.
    let mut root = view;
    for _ in 0..512 {
        match state.uikit.views.get(&root).and_then(|v| v.superview) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    let frames = state.uikit.layout_frames(root);
    let frame = state.uikit.frame_in_window(view, &frames);
    let p = coregraphics::CGPoint::new(point.0, point.1);
    if state.uikit.wave2.nav_bar_ext.contains_key(&view) {
        let (_, back, items) = uikit::wave2::containers::nav_bar_layout(&state.uikit, view, frame);
        if let Some(back) = back {
            if back.contains(p) {
                let nav = state
                    .uikit
                    .wave2
                    .nav_ext
                    .iter()
                    .find(|(_, e)| e.nav_bar == Some(view))
                    .map(|(id, _)| *id)?;
                return Some(BarTap::NavBack(nav));
            }
        }
        for (handle, rect) in items {
            if rect.contains(p) {
                return Some(BarTap::BarItem(handle));
            }
        }
        return None;
    }
    if state.uikit.wave2.tab_bar_ext.contains_key(&view) {
        for (index, rect) in uikit::wave2::containers::tab_bar_layout(&state.uikit, view, frame) {
            if rect.contains(p) {
                let tab = state
                    .uikit
                    .wave2
                    .tab_ext
                    .iter()
                    .find(|(_, e)| e.tab_bar == Some(view))
                    .map(|(id, _)| *id)?;
                return Some(BarTap::TabItem(tab, index));
            }
        }
        return None;
    }
    if state.uikit.wave2.toolbar_ext.contains_key(&view) {
        for (handle, rect) in uikit::wave2::containers::toolbar_layout(&state.uikit, view, frame) {
            if rect.contains(p) {
                return Some(BarTap::BarItem(handle));
            }
        }
        return None;
    }
    None
}

fn deliver_bar_item(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    bar: uikit::ViewId,
    handle: u64,
) -> bool {
    let (target, action) = {
        let state = cell.borrow();
        match state.uikit.wave2.bar_item_ext.get(&handle) {
            Some(ext) => (ext.target.id, ext.action.clone()),
            None => (0, String::new()),
        }
    };
    if action.is_empty() {
        return false;
    }
    deliver_action(cell, core, bar, target, &action)
}

/// Slider value from a window x coordinate.
fn slider_set_from_x(state: &mut HleState, view: uikit::ViewId, x: f32, fire: bool) {
    let frame = window_frame_of(&*state, view);
    let track_inset = 12.0f32;
    let track_width = (frame.size.width - track_inset * 2.0).max(1.0);
    let fraction = ((x - frame.origin.x - track_inset) / track_width).clamp(0.0, 1.0);
    let (min, max, old) = state
        .uikit
        .wave2
        .slider_ext
        .get(&view)
        .map(|s| (s.min, s.max, s.value))
        .unwrap_or((0.0, 1.0, 0.0));
    let value = min + fraction * (max - min);
    if let Some(slider) = state.uikit.wave2.slider_ext.get_mut(&view) {
        slider.value = value;
    }
    if let Some(slider) = state.uikit.sliders.get_mut(&view) {
        slider.value = value;
    }
    if fire && (value - old).abs() > f32::EPSILON {
        state.uikit.fire_control_events(view, 1 << 12);
    }
}

fn stepper_step(state: &mut HleState, view: uikit::ViewId, direction: i32) {
    let (value, min, max, step, wraps) = state
        .uikit
        .wave2
        .stepper_ext
        .get(&view)
        .map(|s| (s.value, s.min, s.max, s.step, s.wraps))
        .unwrap_or((0.0, 0.0, 100.0, 1.0, false));
    let mut next = value + direction as f64 * step;
    if wraps {
        if next > max {
            next = min;
        } else if next < min {
            next = max;
        }
    } else {
        next = next.clamp(min, max);
    }
    if let Some(stepper) = state.uikit.wave2.stepper_ext.get_mut(&view) {
        stepper.value = next;
    }
    if let Some(stepper) = state.uikit.steppers.get_mut(&view) {
        stepper.value = next;
    }
    if (next - value).abs() > f64::EPSILON {
        state.uikit.fire_control_events(view, 1 << 12);
    }
}

/// One touch event through the full UIKit pipeline: hit
/// test, controls, scroll, cells, bars, gestures, responder
/// chain. Returns the number of TouchUpInside deliveries
/// that reached a handler.
/// A view's frame in window coordinates, laid out from
/// the tree root so container chrome (nav and tab content
/// offsets) is included. Laying out from the view itself
/// falls back to stored ancestor frames and misses those
/// offsets, which misjudges touch-inside for controls
/// hosted in containers.
fn window_frame_of(state: &HleState, view: uikit::ViewId) -> coregraphics::CGRect {
    let mut root = view;
    for _ in 0..512 {
        match state.uikit.views.get(&root).and_then(|v| v.superview) {
            Some(parent) => root = parent,
            None => break,
        }
    }
    let frames = state.uikit.layout_frames(root);
    state.uikit.frame_in_window(view, &frames)
}

fn bridge_touch(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    window_handle: u64,
    phase: crate::touch::TouchPhase,
    x: f32,
    y: f32,
) -> Result<usize, BridgeError> {
    use crate::touch::TouchPhase;
    let point = (x, y);
    let now_ms = {
        let mut state = cell.borrow_mut();
        touch_clock_advance(&mut state)
    };
    let mut presses = 0usize;
    match phase {
        TouchPhase::Down => {
            let (hit, chain) = {
                let state = cell.borrow();
                let backing = uikit::ViewId(window_handle as u32);
                let hit = state
                    .uikit
                    .hit_test(backing, coregraphics::CGPoint::new(x, y))
                    .unwrap_or(backing);
                let chain = view_chain(&state, hit);
                (hit, chain)
            };
            let control = chain
                .iter()
                .copied()
                .find(|v| is_control_view(&cell.borrow(), *v));
            let scroll = chain
                .iter()
                .copied()
                .find(|v| is_scroll_view(&cell.borrow(), *v));
            let bar = chain.iter().copied().find_map(|v| {
                let state = cell.borrow();
                bar_tap_of(&state, v, point).map(|tap| (v, tap))
            });
            let alert = {
                let state = cell.borrow();
                chain.iter().copied().find_map(|v| {
                    state
                        .uikit
                        .wave2
                        .alert_buttons
                        .get(&v)
                        .map(|(alert, action)| (uikit::ControllerId(alert.0), *action))
                })
            };
            let cell_ref = {
                let state = cell.borrow();
                let mut found = None;
                for view in &chain {
                    if let Some(ce) = state.uikit.wave2.cell_ext.get(view) {
                        if let Some((s, r)) = ce.index_path {
                            for ancestor in &chain {
                                if state.uikit.wave2.table_ext.contains_key(ancestor) {
                                    found = Some((*ancestor, s, r, false));
                                    break;
                                }
                                if state.uikit.wave2.collection_ext.contains_key(ancestor) {
                                    found = Some((*ancestor, s, r, true));
                                    break;
                                }
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                found
            };
            let guest_cell = {
                let state = cell.borrow();
                chain
                    .iter()
                    .find_map(|view| state.guest_cells.get(&(view.0 as u64)).copied())
            };
            let touch_handle = {
                let state = cell.borrow();
                state
                    .uikit
                    .wave2
                    .touches
                    .keys()
                    .max()
                    .map(|k| k + 1)
                    .unwrap_or(0x7000_0000)
            };
            // shouldReceiveTouch gate: guest recognizers on
            // the hit chain may refuse this touch; refused
            // mirrors are disabled for the sequence and
            // restored at touch end.
            {
                let mut state = cell.borrow_mut();
                state.gesture_fired_this_touch.clear();
            }
            {
                let candidates: Vec<(u64, u64)> = {
                    let state = cell.borrow();
                    let mut out = Vec::new();
                    for view in &chain {
                        if let Some(ext) = state.uikit.wave2.view_ext.get(view) {
                            for handle in &ext.gestures {
                                if let Some((addr, _)) = state
                                    .guest_gestures
                                    .iter()
                                    .find(|(_, h)| *h == handle)
                                {
                                    out.push((*addr, *handle));
                                }
                            }
                        }
                    }
                    out
                };
                if !candidates.is_empty() {
                    let touch_addr = core.object_addr_for("UITouch", touch_handle);
                    for (addr, handle) in candidates {
                        let has_delegate = cell
                            .borrow()
                            .guest_gesture_delegates
                            .contains_key(&addr);
                        if !has_delegate {
                            continue;
                        }
                        let delegate = cell
                            .borrow()
                            .guest_gesture_delegates
                            .get(&addr)
                            .copied()
                            .unwrap_or(0);
                        let allowed = if delegate != 0
                            && object_implements(
                                cell,
                                core,
                                delegate,
                                "gestureRecognizer:shouldReceiveTouch:",
                            ) {
                            guest_call_full(
                                cell,
                                core,
                                delegate,
                                "gestureRecognizer:shouldReceiveTouch:",
                                &[addr, touch_addr],
                                &[],
                            )
                            .map(|r| matches!(r, MsgSendResult::Value(v) if v != 0))
                            .unwrap_or(true)
                        } else {
                            true
                        };
                        if !allowed {
                            let mut state = cell.borrow_mut();
                            let gid = uikit::GestureId(handle as u32);
                            if let Some(ext) =
                                state.uikit.wave2.gesture_ext.get_mut(&gid)
                            {
                                if ext.enabled {
                                    ext.enabled = false;
                                    state.gesture_suppressed.push(handle);
                                }
                            }
                        }
                    }
                }
            }
            {
                let mut state = cell.borrow_mut();
                // Gestures see the touch first.
                for view in &chain {
                    uikit::wave2::misc::gesture_touch_began(
                        &mut state.uikit,
                        *view,
                        coregraphics::CGPoint::new(x, y),
                        now_ms,
                    );
                }
                if let Some(control_view) = control {
                    let enabled = state
                        .uikit
                        .wave2
                        .control_ext
                        .get(&control_view)
                        .map(|c| c.enabled)
                        .unwrap_or(true);
                    if enabled {
                        let ext = state
                            .uikit
                            .wave2
                            .control_ext
                            .entry(control_view)
                            .or_default();
                        ext.tracking = true;
                        ext.touch_inside = true;
                        ext.highlighted = true;
                        state.uikit.fire_control_events(control_view, 1 << 0);
                        // Slider and stepper act on touch down.
                        if state.uikit.wave2.slider_ext.contains_key(&control_view) {
                            let continuous = state
                                .uikit
                                .wave2
                                .slider_ext
                                .get(&control_view)
                                .map(|s| s.continuous)
                                .unwrap_or(true);
                            slider_set_from_x(&mut state, control_view, x, continuous);
                        }
                        if state.uikit.wave2.stepper_ext.contains_key(&control_view) {
                            let frame = window_frame_of(&*state, control_view);
                            let direction = if x < frame.origin.x + frame.size.width / 2.0 {
                                -1
                            } else {
                                1
                            };
                            if let Some(stepper) =
                                state.uikit.wave2.stepper_ext.get_mut(&control_view)
                            {
                                stepper.held_since_ms = now_ms;
                                stepper.held_direction = direction;
                            }
                            stepper_step(&mut state, control_view, direction);
                        }
                        if state.uikit.wave2.segmented_ext.contains_key(&control_view) {
                            let momentary = state
                                .uikit
                                .wave2
                                .segmented_ext
                                .get(&control_view)
                                .map(|s| s.momentary)
                                .unwrap_or(false);
                            if momentary {
                                state.uikit.fire_control_events(control_view, 1 << 12);
                            }
                        }
                    }
                }
                if let Some((_, s, r, _)) = cell_ref {
                    let _ = (s, r);
                    if let Some((table, s, r, _)) = cell_ref {
                        if let Some(cell_view) = state
                            .uikit
                            .wave2
                            .table_ext
                            .get(&table)
                            .and_then(|te| te.cells.get(&(s, r)).copied())
                            .map(|c| c.view)
                            .or_else(|| {
                                state
                                    .uikit
                                    .wave2
                                    .collection_ext
                                    .get(&table)
                                    .and_then(|ce| ce.cells.get(&(s, r)).copied())
                                    .map(|c| c.view)
                            })
                        {
                            if let Some(ce) = state.uikit.wave2.cell_ext.get_mut(&cell_view) {
                                ce.highlighted = true;
                            }
                        }
                    }
                }
                state.touch_state = Some(BridgeTouch {
                    hit_view: hit,
                    start: point,
                    last: point,
                    start_ms: now_ms,
                    scroll_view: scroll,
                    touch_handle,
                    gesture_cancelled_control: false,
                    control_view: control,
                    cell_ref,
                    guest_cell,
                    bar,
                    alert,
                    scroll_started: false,
                    last_ms: now_ms,
                });
            }
            if let Some((table_addr, section, row, is_collection)) = guest_cell {
                let selector = if is_collection {
                    "gu_highlightSection:item:highlighted:"
                } else {
                    "gu_highlightSection:row:highlighted:"
                };
                let _ = guest_call_full(
                    cell,
                    core,
                    table_addr,
                    selector,
                    &[section as u64, row as u64, 1],
                    &[],
                );
            }
            deliver_touch_responder(cell, core, &chain, "touchesBegan:withEvent:", 0, point, touch_handle);
            presses += drain_uikit_pending(cell, core);
        }
        TouchPhase::Move => {
            let Some(touch) = cell.borrow_mut().touch_state.take() else {
                return Ok(0);
            };
            let chain = view_chain(&cell.borrow(), touch.hit_view);
            let mut touch = touch;
            {
                let mut state = cell.borrow_mut();
                for view in &chain {
                    uikit::wave2::misc::gesture_touch_moved(
                        &mut state.uikit,
                        *view,
                        coregraphics::CGPoint::new(x, y),
                        now_ms,
                    );
                }
                if gesture_cancels_control(&state, &chain) {
                    touch.gesture_cancelled_control = true;
                }
                let dx = x - touch.start.0;
                let dy = y - touch.start.1;
                let distance = (dx * dx + dy * dy).sqrt();
                // Scroll takeover past the slop threshold.
                if let Some(scroll_view) = touch.scroll_view {
                    let scroll_enabled = state
                        .uikit
                        .wave2
                        .scroll_ext
                        .get(&scroll_view)
                        .map(|e| e.scroll_enabled)
                        .unwrap_or(true);
                    if scroll_enabled && distance > 10.0 {
                        if !touch.scroll_started {
                            touch.scroll_started = true;
                            let offset = scroll_offset(&state, scroll_view);
                            if let Some(ext) = state.uikit.wave2.scroll_ext.get_mut(&scroll_view) {
                                ext.drag_start_offset = offset;
                                ext.drag_start_point = touch.start;
                                ext.dragging = true;
                                ext.tracking = true;
                                ext.decelerating = false;
                            }
                            state.uikit.wave2.pending_events.push(
                                uikit::wave2::Wave2Event::ScrollWillBeginDragging {
                                    view: scroll_view,
                                },
                            );
                            if let Some(control_view) = touch.control_view {
                                if let Some(ext) =
                                    state.uikit.wave2.control_ext.get_mut(&control_view)
                                {
                                    if ext.tracking {
                                        ext.tracking = false;
                                        ext.highlighted = false;
                                        state.uikit.fire_control_events(control_view, 1 << 8);
                                    }
                                }
                            }
                        }
                        let (start_offset, start_point) = state
                            .uikit
                            .wave2
                            .scroll_ext
                            .get(&scroll_view)
                            .map(|e| (e.drag_start_offset, e.drag_start_point))
                            .unwrap_or(((0.0, 0.0), touch.start));
                        let dt = (now_ms.saturating_sub(touch.last_ms)) as f32 / 1000.0;
                        if dt > 0.0 {
                            if let Some(ext) = state.uikit.wave2.scroll_ext.get_mut(&scroll_view) {
                                ext.velocity = (
                                    (touch.last.0 - x) / dt,
                                    (touch.last.1 - y) / dt,
                                );
                                ext.last_move_ms = now_ms;
                            }
                        }
                        set_scroll_offset(
                            &mut state,
                            scroll_view,
                            (
                                start_offset.0 - (x - start_point.0),
                                start_offset.1 - (y - start_point.1),
                            ),
                        );
                    }
                }
                // Control drag tracking.
                if let Some(control_view) = touch.control_view {
                    if !touch.scroll_started {
                        let frame = window_frame_of(&*state, control_view);
                        let inside = frame.contains(coregraphics::CGPoint::new(x, y));
                        if let Some(ext) = state.uikit.wave2.control_ext.get_mut(&control_view) {
                            if ext.tracking {
                                ext.touch_inside = inside;
                                ext.highlighted = inside;
                            }
                        }
                        state.uikit.fire_control_events(
                            control_view,
                            if inside { 1 << 2 } else { 1 << 3 },
                        );
                        if state.uikit.wave2.slider_ext.contains_key(&control_view) {
                            let continuous = state
                                .uikit
                                .wave2
                                .slider_ext
                                .get(&control_view)
                                .map(|s| s.continuous)
                                .unwrap_or(true);
                            slider_set_from_x(&mut state, control_view, x, continuous);
                        }
                    }
                }
                touch.last = point;
                touch.last_ms = now_ms;
                state.touch_state = Some(touch);
            }
            let touch_handle = cell
                .borrow()
                .touch_state
                .as_ref()
                .map(|t| t.touch_handle)
                .unwrap_or(0);
            deliver_touch_responder(cell, core, &chain, "touchesMoved:withEvent:", 1, point, touch_handle);
            presses += drain_uikit_pending(cell, core);
        }
        TouchPhase::Up | TouchPhase::Cancel => {
            let cancelled = phase == TouchPhase::Cancel;
            let Some(touch) = cell.borrow_mut().touch_state.take() else {
                return Ok(0);
            };
            let chain = view_chain(&cell.borrow(), touch.hit_view);
            let dx = x - touch.start.0;
            let dy = y - touch.start.1;
            let distance = (dx * dx + dy * dy).sqrt();
            let duration = now_ms.saturating_sub(touch.start_ms);
            let is_tap = !cancelled && distance < 20.0 && duration < 500;
            {
                let mut state = cell.borrow_mut();
                for view in &chain {
                    uikit::wave2::misc::gesture_touch_ended(
                        &mut state.uikit,
                        *view,
                        coregraphics::CGPoint::new(x, y),
                        now_ms,
                        cancelled,
                    );
                }
                // Restore recognizers the shouldReceiveTouch
                // gate suppressed for this touch.
                for handle in std::mem::take(&mut state.gesture_suppressed) {
                    let gid = uikit::GestureId(handle as u32);
                    if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                        ext.enabled = true;
                    }
                }
                if gesture_cancels_control(&state, &chain) {
                    // A fired gesture with cancelsTouchesInView
                    // suppresses the control press.
                    if let Some(control_view) = touch.control_view {
                        if let Some(ext) = state.uikit.wave2.control_ext.get_mut(&control_view) {
                            ext.tracking = false;
                            ext.highlighted = false;
                        }
                        state.uikit.fire_control_events(control_view, 1 << 8);
                    }
                }
            }
            let gesture_cancelled = touch.gesture_cancelled_control
                || gesture_cancels_control(&cell.borrow(), &chain);
            // Scroll end: paging snap or deceleration.
            if let Some(scroll_view) = touch.scroll_view {
                let mut state = cell.borrow_mut();
                if touch.scroll_started {
                    let (velocity, paging) = state
                        .uikit
                        .wave2
                        .scroll_ext
                        .get(&scroll_view)
                        .map(|e| (e.velocity, e.paging))
                        .unwrap_or(((0.0, 0.0), false));
                    let offset = scroll_offset(&state, scroll_view);
                    let viewport = state
                        .uikit
                        .views
                        .get(&scroll_view)
                        .map(|v| (v.frame.width(), v.frame.height()))
                        .unwrap_or((0.0, 0.0));
                    // Refresh control trigger.
                    let refresh = state
                        .uikit
                        .wave2
                        .scroll_ext
                        .get(&scroll_view)
                        .and_then(|e| e.refresh_control);
                    if let Some(rc) = refresh {
                        if offset.1 < -60.0 && !cancelled {
                            let was = state
                                .uikit
                                .wave2
                                .refresh_ext
                                .get(&rc)
                                .map(|r| r.refreshing)
                                .unwrap_or(false);
                            if !was {
                                if let Some(ext) = state.uikit.wave2.refresh_ext.get_mut(&rc) {
                                    ext.refreshing = true;
                                }
                                state.uikit.fire_control_events(rc, 1 << 12);
                            }
                        }
                    }
                    let mut decelerate = false;
                    if paging && !cancelled {
                        let page_x = if viewport.0 > 0.0 {
                            (offset.0 / viewport.0).round() * viewport.0
                        } else {
                            offset.0
                        };
                        let page_y = if viewport.1 > 0.0 {
                            (offset.1 / viewport.1).round() * viewport.1
                        } else {
                            offset.1
                        };
                        set_scroll_offset(&mut state, scroll_view, (page_x, page_y));
                    } else if !cancelled
                        && (velocity.0.abs() > 50.0 || velocity.1.abs() > 50.0)
                    {
                        decelerate = true;
                    }
                    if let Some(ext) = state.uikit.wave2.scroll_ext.get_mut(&scroll_view) {
                        ext.dragging = false;
                        ext.tracking = false;
                        ext.decelerating = decelerate;
                    }
                    state.uikit.wave2.pending_events.push(
                        uikit::wave2::Wave2Event::ScrollDidEndDragging {
                            view: scroll_view,
                            decelerate,
                        },
                    );
                    if paging && !cancelled {
                        state.uikit.wave2.pending_events.push(
                            uikit::wave2::Wave2Event::ScrollDidEndDecelerating {
                                view: scroll_view,
                            },
                        );
                    }
                }
            }
            // Alert button.
            if is_tap {
                if let Some((alert_cid, action)) = touch.alert {
                    let mut state = cell.borrow_mut();
                    uikit::wave2::containers::choose_alert_action(
                        &mut state.uikit,
                        alert_cid,
                        action,
                    );
                }
            }
            // Bar tap.
            if is_tap {
                if let Some((bar_view, tap)) = &touch.bar {
                    match tap {
                        BarTap::NavBack(nav) => {
                            // Guest-backed nav controllers pop
                            // through their guest IMP so the
                            // guest stack stays authoritative.
                            let guest_addr = {
                                let state = cell.borrow();
                                guest_controller_addr(&state, nav.0 as u64)
                            };
                            if let Some(addr) = guest_addr {
                                let _ = guest_call_full(
                                    cell,
                                    core,
                                    addr,
                                    "popViewControllerAnimated:",
                                    &[1],
                                    &[],
                                );
                            } else {
                                let mut state = cell.borrow_mut();
                                uikit::wave2::containers::nav_pop(&mut state.uikit, *nav, true);
                            }
                        }
                        BarTap::BarItem(handle) => {
                            if deliver_bar_item(cell, core, *bar_view, *handle) {
                                presses += 1;
                            }
                        }
                        BarTap::TabItem(tab, index) => {
                            let guest_addr = {
                                let state = cell.borrow();
                                guest_controller_addr(&state, tab.0 as u64)
                            };
                            if let Some(addr) = guest_addr {
                                let _ = guest_call_full(
                                    cell,
                                    core,
                                    addr,
                                    "setSelectedIndex:",
                                    &[*index as u64],
                                    &[],
                                );
                            } else {
                                let mut state = cell.borrow_mut();
                                uikit::wave2::containers::tab_select(
                                    &mut state.uikit,
                                    *tab,
                                    *index,
                                    false,
                                );
                            }
                        }
                    }
                }
            }
            // Control release.
            if let Some(control_view) = touch.control_view {
                let inside = {
                    let state = cell.borrow();
                    let frame = window_frame_of(&*state, control_view);
                    frame.contains(coregraphics::CGPoint::new(x, y))
                };
                let tracking = cell
                    .borrow()
                    .uikit
                    .wave2
                    .control_ext
                    .get(&control_view)
                    .map(|c| c.tracking)
                    .unwrap_or(false);

                if tracking && !gesture_cancelled && !touch.scroll_started {
                    {
                        let mut state = cell.borrow_mut();
                        if let Some(ext) = state.uikit.wave2.control_ext.get_mut(&control_view) {
                            ext.tracking = false;
                            ext.highlighted = false;
                            ext.touch_inside = inside;
                        }
                        if cancelled {
                            state.uikit.fire_control_events(control_view, 1 << 8);
                        } else if inside {
                            if state.uikit.buttons.contains_key(&control_view) {
                                let _ = state.uikit.press_button(control_view);
                            } else {
                                state.uikit.fire_control_events(control_view, 1 << 6);
                            }
                            // Switch toggles on release inside.
                            if state.uikit.wave2.switch_ext.contains_key(&control_view) {
                                let on = state
                                    .uikit
                                    .wave2
                                    .switch_ext
                                    .get(&control_view)
                                    .map(|s| s.on)
                                    .unwrap_or(false);
                                if let Some(ext) =
                                    state.uikit.wave2.switch_ext.get_mut(&control_view)
                                {
                                    ext.on = !on;
                                }
                                if let Some(sw) = state.uikit.switches.get_mut(&control_view) {
                                    sw.on = !on;
                                }
                                state.uikit.fire_control_events(control_view, 1 << 12);
                            }
                            // Slider final value.
                            if state.uikit.wave2.slider_ext.contains_key(&control_view) {
                                let continuous = state
                                    .uikit
                                    .wave2
                                    .slider_ext
                                    .get(&control_view)
                                    .map(|s| s.continuous)
                                    .unwrap_or(true);
                                slider_set_from_x(&mut state, control_view, x, !continuous);
                            }
                            // Segmented selection.
                            if state.uikit.wave2.segmented_ext.contains_key(&control_view) {
                                let frame = window_frame_of(&*state, control_view);
                                let (count, momentary, widths) = state
                                    .uikit
                                    .wave2
                                    .segmented_ext
                                    .get(&control_view)
                                    .map(|s| {
                                        (
                                            s.segments.len().max(1),
                                            s.momentary,
                                            s.widths.clone(),
                                        )
                                    })
                                    .unwrap_or((1, false, Vec::new()));
                                let local_x = x - frame.origin.x;
                                let mut index = count - 1;
                                if widths.len() == count && widths.iter().all(|w| *w > 0.0) {
                                    let mut acc = 0.0;
                                    for (i, w) in widths.iter().enumerate() {
                                        acc += w;
                                        if local_x < acc {
                                            index = i;
                                            break;
                                        }
                                    }
                                } else {
                                    let seg_width = frame.size.width / count as f32;
                                    index = ((local_x / seg_width.max(1.0)) as usize)
                                        .min(count - 1);
                                }
                                let enabled = state
                                    .uikit
                                    .wave2
                                    .segmented_ext
                                    .get(&control_view)
                                    .and_then(|s| s.enabled_segments.get(index).copied())
                                    .unwrap_or(true);
                                if enabled && !momentary {
                                    if let Some(ext) =
                                        state.uikit.wave2.segmented_ext.get_mut(&control_view)
                                    {
                                        ext.selected = index as i64;
                                    }
                                    let _ = state
                                        .uikit
                                        .select_segment(control_view, index as i32);
                                    state.uikit.fire_control_events(control_view, 1 << 12);
                                    // Search scope sync.
                                    let search_bar = state
                                        .uikit
                                        .wave2
                                        .search_bar_ext
                                        .iter()
                                        .find(|(_, sb)| sb.segmented == control_view)
                                        .map(|(bar, _)| *bar);
                                    if let Some(bar) = search_bar {
                                        if let Some(sb) =
                                            state.uikit.wave2.search_bar_ext.get_mut(&bar)
                                        {
                                            sb.selected_scope = index as i64;
                                        }
                                        state.uikit.wave2.pending_events.push(
                                            uikit::wave2::Wave2Event::SearchScopeChanged {
                                                bar,
                                            },
                                        );
                                    }
                                }
                            }
                            // Page control side tap.
                            if state.uikit.wave2.page_ext.contains_key(&control_view) {
                                let frame = window_frame_of(&*state, control_view);
                                let (pages, current) = state
                                    .uikit
                                    .wave2
                                    .page_ext
                                    .get(&control_view)
                                    .map(|p| (p.number_of_pages, p.current_page))
                                    .unwrap_or((0, 0));
                                let center_x = frame.origin.x + frame.size.width / 2.0;
                                let next = if x < center_x {
                                    current - 1
                                } else {
                                    current + 1
                                }
                                .clamp(0, (pages - 1).max(0));
                                if next != current {
                                    if let Some(ext) =
                                        state.uikit.wave2.page_ext.get_mut(&control_view)
                                    {
                                        ext.current_page = next;
                                    }
                                    if let Some(pc) =
                                        state.uikit.page_controls.get_mut(&control_view)
                                    {
                                        pc.current_page = next as u32;
                                    }
                                    state.uikit.fire_control_events(control_view, 1 << 12);
                                }
                            }
                            // Picker row tap.
                            if state.uikit.wave2.picker_ext.contains_key(&control_view) {
                                let frame = window_frame_of(&*state, control_view);
                                let (counts, selected, widths, heights) = state
                                    .uikit
                                    .wave2
                                    .picker_ext
                                    .get(&control_view)
                                    .map(|p| {
                                        (
                                            p.component_counts.clone(),
                                            p.selected.clone(),
                                            p.component_widths.clone(),
                                            p.row_heights.clone(),
                                        )
                                    })
                                    .unwrap_or_default();
                                if !counts.is_empty() {
                                    let local_x = x - frame.origin.x;
                                    let mut component = counts.len() - 1;
                                    if widths.len() == counts.len()
                                        && widths.iter().all(|w| *w > 0.0)
                                    {
                                        let mut acc = 0.0;
                                        for (i, w) in widths.iter().enumerate() {
                                            acc += w;
                                            if local_x < acc {
                                                component = i;
                                                break;
                                            }
                                        }
                                    } else {
                                        let cw = frame.size.width / counts.len() as f32;
                                        component = ((local_x / cw.max(1.0)) as usize)
                                            .min(counts.len() - 1);
                                    }
                                    let row_height = heights
                                        .get(component)
                                        .copied()
                                        .filter(|h| *h > 0.0)
                                        .unwrap_or(44.0);
                                    let center_y =
                                        frame.origin.y + frame.size.height / 2.0;
                                    let current_row =
                                        selected.get(component).copied().unwrap_or(0);
                                    let delta = ((y - center_y) / row_height).round() as i64;
                                    let row = (current_row + delta)
                                        .clamp(0, (counts[component] as i64 - 1).max(0));
                                    if let Some(ext) =
                                        state.uikit.wave2.picker_ext.get_mut(&control_view)
                                    {
                                        if let Some(slot) = ext.selected.get_mut(component) {
                                            *slot = row;
                                        }
                                    }
                                    let _ = state.uikit.select_picker_row(
                                        control_view,
                                        row as i32,
                                        component,
                                    );
                                    state.uikit.wave2.pending_events.push(
                                        uikit::wave2::Wave2Event::PickerDidSelect {
                                            view: control_view,
                                            row,
                                            component: component as i64,
                                        },
                                    );
                                }
                            }
                            // Text input focus.
                            let is_text = state
                                .uikit
                                .wave2
                                .text_field_ext
                                .contains_key(&control_view)
                                || state
                                    .uikit
                                    .wave2
                                    .text_view_ext
                                    .contains_key(&control_view);
                            if is_text {
                                drop(state);
                                focus_text_input(cell, core, control_view);
                            } else if state
                                .uikit
                                .wave2
                                .search_bar_ext
                                .contains_key(&control_view)
                            {
                                let (field, cancel, delegate) = state
                                    .uikit
                                    .wave2
                                    .search_bar_ext
                                    .get(&control_view)
                                    .map(|sb| (sb.text_field, sb.cancel_button, sb.delegate))
                                    .unwrap_or((control_view, control_view, 0));
                                drop(state);
                                if touch.hit_view == cancel {
                                    resign_text_input(cell, core, field);
                                    cell.borrow_mut().uikit.wave2.pending_events.push(
                                        uikit::wave2::Wave2Event::SearchCancelClicked {
                                            bar: control_view,
                                        },
                                    );
                                } else {
                                    let bar_addr = view_addr(cell, core, control_view);
                                    if delegate_gate(
                                        cell,
                                        core,
                                        delegate,
                                        "searchBarShouldBeginEditing:",
                                        &[bar_addr],
                                    ) {
                                        focus_text_input(cell, core, field);
                                    }
                                }
                            }
                        } else {
                            state.uikit.fire_control_events(control_view, 1 << 7);
                        }
                    }
                }
            }
            // Cell selection on tap.
            if is_tap && !touch.scroll_started {
                if let Some((table, s, r, is_collection)) = touch.cell_ref {
                    select_cell_tap(cell, core, table, s, r, is_collection);
                }
                if let Some((table_addr, section, row, is_collection)) = touch.guest_cell {
                    let selector = if is_collection {
                        "gu_tapSection:item:"
                    } else {
                        "gu_tapSection:row:"
                    };
                    let _ = guest_call_full(
                        cell,
                        core,
                        table_addr,
                        selector,
                        &[section as u64, row as u64],
                        &[],
                    );
                }
            }
            if let Some((table_addr, section, row, is_collection)) = touch.guest_cell {
                let selector = if is_collection {
                    "gu_highlightSection:item:highlighted:"
                } else {
                    "gu_highlightSection:row:highlighted:"
                };
                let _ = guest_call_full(
                    cell,
                    core,
                    table_addr,
                    selector,
                    &[section as u64, row as u64, 0],
                    &[],
                );
            }
            {
                let mut state = cell.borrow_mut();
                if let Some((table, s, r, _)) = touch.cell_ref {
                    if let Some(cell_view) = state
                        .uikit
                        .wave2
                        .table_ext
                        .get(&table)
                        .and_then(|te| te.cells.get(&(s, r)).copied())
                        .map(|c| c.view)
                        .or_else(|| {
                            state
                                .uikit
                                .wave2
                                .collection_ext
                                .get(&table)
                                .and_then(|ce| ce.cells.get(&(s, r)).copied())
                                .map(|c| c.view)
                        })
                    {
                        if let Some(ce) = state.uikit.wave2.cell_ext.get_mut(&cell_view) {
                            ce.highlighted = false;
                        }
                    }
                }
                state.uikit.wave2.touches.remove(&touch.touch_handle);
            }
            deliver_touch_responder(
                cell,
                core,
                &chain,
                if cancelled {
                    "touchesCancelled:withEvent:"
                } else {
                    "touchesEnded:withEvent:"
                },
                if cancelled { 3 } else { 2 },
                point,
                touch.touch_handle,
            );
            presses += drain_uikit_pending(cell, core);
        }
    }
    Ok(presses)
}

/// Table/collection cell tap: delegate gate, host selection,
/// didSelect event.
fn select_cell_tap(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    table: uikit::ViewId,
    s: usize,
    r: usize,
    is_collection: bool,
) {
    let (delegate, allows, multiple, already) = {
        let state = cell.borrow();
        if is_collection {
            state
                .uikit
                .wave2
                .collection_ext
                .get(&table)
                .map(|ce| {
                    (
                        ce.delegate,
                        ce.allows_selection,
                        ce.allows_multiple,
                        ce.selected_items.contains(&(s, r)),
                    )
                })
                .unwrap_or((0, false, false, false))
        } else {
            state
                .uikit
                .wave2
                .table_ext
                .get(&table)
                .map(|te| {
                    (
                        te.delegate,
                        te.allows_selection,
                        te.allows_multiple,
                        te.selected_rows.contains(&(s, r)),
                    )
                })
                .unwrap_or((0, false, false, false))
        }
    };
    if !allows {
        return;
    }
    let table_addr = view_addr(cell, core, table);
    let ip_addr = indexpath_addr(cell, core, s, r);
    if already && multiple {
        // Tapping a selected item in multiple-selection mode
        // deselects it.
        let gate_selector = if is_collection {
            "collectionView:shouldDeselectItemAtIndexPath:"
        } else {
            "tableView:willDeselectRowAtIndexPath:"
        };
        if !delegate_gate(cell, core, delegate, gate_selector, &[table_addr, ip_addr]) {
            return;
        }
        let mut state = cell.borrow_mut();
        if is_collection {
            uikit::wave2::controls::deselect_collection_item(&mut state.uikit, table, s, r);
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::CollectionDidDeselect {
                    view: table,
                    section: s,
                    item: r,
                },
            );
        } else {
            uikit::wave2::controls::deselect_table_row(&mut state.uikit, table, s, r);
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::TableDidDeselect {
                    view: table,
                    section: s,
                    row: r,
                },
            );
        }
        return;
    }
    let gate_selector = if is_collection {
        "collectionView:shouldSelectItemAtIndexPath:"
    } else {
        "tableView:willSelectRowAtIndexPath:"
    };
    if !delegate_gate(cell, core, delegate, gate_selector, &[table_addr, ip_addr]) {
        return;
    }
    let mut state = cell.borrow_mut();
    if is_collection {
        uikit::wave2::controls::select_collection_item(&mut state.uikit, table, s, r, multiple);
        state.uikit.wave2.pending_events.push(
            uikit::wave2::Wave2Event::CollectionDidSelect {
                view: table,
                section: s,
                item: r,
            },
        );
    } else {
        uikit::wave2::controls::select_table_row(&mut state.uikit, table, s, r, multiple);
        state.uikit.wave2.pending_events.push(
            uikit::wave2::Wave2Event::TableDidSelect {
                view: table,
                section: s,
                row: r,
            },
        );
    }
}

/// Advance time: gesture timers, stepper auto-repeat, scroll
/// deceleration. Returns TouchUpInside deliveries.
fn bridge_tick(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    ms: u64,
) -> Result<usize, BridgeError> {
    let now_ms = {
        let mut state = cell.borrow_mut();
        state.clock_ms += ms;
        state.uikit.wave2.clock_ms = state.clock_ms;
        let now = state.clock_ms;
        uikit::wave2::misc::gesture_tick(&mut state.uikit, now);
        // Fire due NSTimers/performs on the virtual clock:
        // foundation time starts at the wall clock at launch
        // (first tick pins the override) and advances with
        // tick() so timer gates are deterministic.
        let base = match state.foundation_clock_base {
            Some(base) => base,
            None => {
                let base = state.foundation.now();
                state.foundation_clock_base = Some(base);
                base
            }
        };
        let virtual_now = base + (now as f64) / 1000.0;
        state.foundation.set_now_override(Some(virtual_now));
        let limit = state.foundation.now_reference();
        state.foundation.advance_run_loop(limit);
        // Stepper auto-repeat while held.
        if let Some(touch) = state.touch_state.as_ref() {
            if let Some(control_view) = touch.control_view {
                let held = state
                    .uikit
                    .wave2
                    .stepper_ext
                    .get(&control_view)
                    .map(|s| (s.held_since_ms, s.held_direction, s.autorepeat));
                if let Some((since, direction, autorepeat)) = held {
                    if autorepeat && since > 0 && now.saturating_sub(since) >= 500 {
                        let repeats = ((now - since - 500) / 100) as usize;
                        let previous = state
                            .uikit
                            .wave2
                            .stepper_ext
                            .get(&control_view)
                            .map(|s| s.value);
                        for _ in 0..repeats.min(20) {
                            stepper_step(&mut state, control_view, direction);
                        }
                        let _ = previous;
                        if let Some(stepper) =
                            state.uikit.wave2.stepper_ext.get_mut(&control_view)
                        {
                            stepper.held_since_ms = now - 400;
                        }
                    }
                }
            }
        }
        // Scroll deceleration.
        let decelerating: Vec<uikit::ViewId> = state
            .uikit
            .wave2
            .scroll_ext
            .iter()
            .filter(|(_, e)| e.decelerating)
            .map(|(id, _)| *id)
            .collect();
        for view in decelerating {
            let (velocity, rate) = state
                .uikit
                .wave2
                .scroll_ext
                .get(&view)
                .map(|e| (e.velocity, e.deceleration))
                .unwrap_or(((0.0, 0.0), 0.998));
            let dt = ms as f32 / 1000.0;
            let offset = scroll_offset(&state, view);
            let next = (offset.0 + velocity.0 * dt, offset.1 + velocity.1 * dt);
            let decay = rate.powf(ms as f32);
            let new_velocity = (velocity.0 * decay, velocity.1 * decay);
            set_scroll_offset(&mut state, view, next);
            let settled = scroll_offset(&state, view) == offset;
            if let Some(ext) = state.uikit.wave2.scroll_ext.get_mut(&view) {
                ext.velocity = new_velocity;
                if (new_velocity.0.abs() < 10.0 && new_velocity.1.abs() < 10.0) || settled {
                    ext.decelerating = false;
                    state.uikit.wave2.pending_events.push(
                        uikit::wave2::Wave2Event::ScrollDidEndDecelerating { view },
                    );
                }
            }
        }
        now
    };
    let _ = now_ms;
    // Deliver timers/performs the run-loop advance fired.
    drain_foundation_pending(cell, core);
    Ok(drain_uikit_pending(cell, core))
}

/// Keyboard text insertion into the first responder, with
/// the shouldChange delegate gate.
fn bridge_keyboard_insert(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    text: &str,
) -> Result<(), BridgeError> {
    let Some(view) = cell.borrow().uikit.first_responder else {
        return Ok(());
    };
    let (is_field, delegate, range) = {
        let state = cell.borrow();
        if let Some(tf) = state.uikit.wave2.text_field_ext.get(&view) {
            (true, tf.delegate, tf.selected_range)
        } else if let Some(tv) = state.uikit.wave2.text_view_ext.get(&view) {
            if !tv.editable {
                return Ok(());
            }
            (false, tv.delegate, tv.selected_range)
        } else {
            return Ok(());
        }
    };
    let addr = view_addr(cell, core, view);
    let text_addr = {
        let mut state = cell.borrow_mut();
        let id = state.foundation.nsstring(text);
        state.addr_of(core, id)
    };
    let selector = if is_field {
        "textField:shouldChangeCharactersInRange:replacementString:"
    } else {
        "textView:shouldChangeTextInRange:replacementText:"
    };
    // NSRange travels as two integer registers.
    if !delegate_gate(
        cell,
        core,
        delegate,
        selector,
        &[addr, range.0 as u64, range.1 as u64, text_addr],
    ) {
        return Ok(());
    }
    {
        let mut state = cell.borrow_mut();
        // text_input_insert fires EditingChanged itself.
        uikit::wave2::controls::text_input_insert(&mut state.uikit, view, text);
        if is_field {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::TextFieldDidChange { view },
            );
        } else {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::TextViewDidChange { view },
            );
        }
        // Search bars report text changes to their delegate.
        let search_bar = state
            .uikit
            .wave2
            .search_bar_ext
            .iter()
            .find(|(_, sb)| sb.text_field == view)
            .map(|(bar, _)| *bar);
        if let Some(bar) = search_bar {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::SearchTextChanged { bar },
            );
        }
    }
    drain_uikit_pending(cell, core);
    Ok(())
}

fn bridge_keyboard_delete(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
) -> Result<(), BridgeError> {
    let Some(view) = cell.borrow().uikit.first_responder else {
        return Ok(());
    };
    let (is_field, delegate, range) = {
        let state = cell.borrow();
        if let Some(tf) = state.uikit.wave2.text_field_ext.get(&view) {
            (true, tf.delegate, tf.selected_range)
        } else if let Some(tv) = state.uikit.wave2.text_view_ext.get(&view) {
            if !tv.editable {
                return Ok(());
            }
            (false, tv.delegate, tv.selected_range)
        } else {
            return Ok(());
        }
    };
    let delete_range = if range.1 > 0 {
        range
    } else if range.0 > 0 {
        (range.0 - 1, 1)
    } else {
        return Ok(());
    };
    let addr = view_addr(cell, core, view);
    let empty_addr = {
        let mut state = cell.borrow_mut();
        let id = state.foundation.nsstring("");
        state.addr_of(core, id)
    };
    let selector = if is_field {
        "textField:shouldChangeCharactersInRange:replacementString:"
    } else {
        "textView:shouldChangeTextInRange:replacementText:"
    };
    if !delegate_gate(
        cell,
        core,
        delegate,
        selector,
        &[addr, delete_range.0 as u64, delete_range.1 as u64, empty_addr],
    ) {
        return Ok(());
    }
    {
        let mut state = cell.borrow_mut();
        uikit::wave2::controls::text_input_delete_backward(&mut state.uikit, view);
        if is_field {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::TextFieldDidChange { view },
            );
        } else {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::TextViewDidChange { view },
            );
        }
        let search_bar = state
            .uikit
            .wave2
            .search_bar_ext
            .iter()
            .find(|(_, sb)| sb.text_field == view)
            .map(|(bar, _)| *bar);
        if let Some(bar) = search_bar {
            state.uikit.wave2.pending_events.push(
                uikit::wave2::Wave2Event::SearchTextChanged { bar },
            );
        }
    }
    drain_uikit_pending(cell, core);
    Ok(())
}

fn bridge_keyboard_return(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
) -> Result<(), BridgeError> {
    let Some(view) = cell.borrow().uikit.first_responder else {
        return Ok(());
    };
    let (is_field, delegate) = {
        let state = cell.borrow();
        if let Some(tf) = state.uikit.wave2.text_field_ext.get(&view) {
            (true, tf.delegate)
        } else if state.uikit.wave2.text_view_ext.contains_key(&view) {
            return bridge_keyboard_insert(cell, core, "\n");
        } else {
            return Ok(());
        }
    };
    let _ = is_field;
    let addr = view_addr(cell, core, view);
    // Search fields report the search button.
    let search_bar = {
        let state = cell.borrow();
        state
            .uikit
            .wave2
            .search_bar_ext
            .iter()
            .find(|(_, sb)| sb.text_field == view)
            .map(|(bar, _)| *bar)
    };
    if let Some(bar) = search_bar {
        cell.borrow_mut().uikit.wave2.pending_events.push(
            uikit::wave2::Wave2Event::SearchButtonClicked { bar },
        );
        drain_uikit_pending(cell, core);
        return Ok(());
    }
    let _ = delegate_gate(cell, core, delegate, "textFieldShouldReturn:", &[addr]);
    drain_uikit_pending(cell, core);
    Ok(())
}

/// Run guest `drawRect:` for views that need display, into
/// their draw caches, before rendering.
fn prepare_guest_draw(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    window_handle: u64,
) {
    let targets: Vec<(u64, uikit::ViewId, f32, f32)> = {
        let state = cell.borrow();
        let backing = uikit::ViewId(window_handle as u32);
        let frames = state.uikit.layout_frames(backing);
        let mut out = Vec::new();
        let mut stack = vec![backing];
        while let Some(id) = stack.pop() {
            let Some(view) = state.uikit.views.get(&id) else {
                continue;
            };
            stack.extend(view.subviews.iter().copied());
            let Some(addr) = state
                .guest_views
                .iter()
                .find(|(_, h)| **h == id.0 as u64)
                .map(|(addr, _)| *addr)
            else {
                continue;
            };
            let ext = state.uikit.view_ext(id);
            if ext.draw_cache.is_some() && !ext.needs_display {
                continue;
            }
            // The guest UIKit dylib defines an empty
            // `drawRect:` on UIView itself; only an app class
            // overriding it draws custom content. A system
            // class definition means the host mirror renders
            // the view natively, so no draw cache is taken.
            let implements = match core.resolve_receiver(addr) {
                Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
                    let mut current = Some(class);
                    let mut app_draws = false;
                    while let Some(name) = current {
                        if core.guest_imp_in_class(&name, "drawRect:", false).is_some() {
                            app_draws = !matches!(
                                name.as_str(),
                                "UIView"
                                    | "UILabel"
                                    | "UIButton"
                                    | "UIImageView"
                                    | "UIControl"
                                    | "UIWindow"
                                    | "UIResponder"
                            );
                            break;
                        }
                        current = core.superclass_name(&name).map(|s| s.to_string());
                    }
                    app_draws
                }
                _ => false,
            };
            if !implements {
                continue;
            }
            let frame = frames.get(&id).copied().unwrap_or(view.frame);
            if frame.size.width > 0.0 && frame.size.height > 0.0 {
                out.push((addr, id, frame.size.width, frame.size.height));
            }
        }
        out
    };
    for (addr, view, width, height) in targets {
        {
            let mut state = cell.borrow_mut();
            uikit::wave2::misc::graphics_begin_image(
                &mut state.uikit,
                coregraphics::CGSize::new(width, height),
                false,
                3.0,
            );
        }
        let _ = guest_call_full(
            cell,
            core,
            addr,
            "drawRect:",
            &[],
            &[0.0, 0.0, width as f64, height as f64],
        );
        let mut state = cell.borrow_mut();
        let image_handle = uikit::wave2::misc::graphics_end_image(&mut state.uikit);
        if image_handle != 0 {
            let image = state
                .uikit
                .wave2
                .images
                .get(&image_handle)
                .map(|i| i.image.clone());
            let ext = state.uikit.view_ext_mut(view);
            ext.draw_cache = image;
            ext.draw_cache_scale = 3.0;
            ext.needs_display = false;
        }
    }
}

/// URL schemes and the principal class from an Info.plist,
/// read through Foundation's plist serialization.
fn bundle_info_facts(state: &mut HleState, info: &[u8]) -> (Vec<String>, Option<String>, Option<String>) {
    let data = state.foundation.nsdata(info);
    let root = match state.foundation.send_class_message(
        "NSPropertyListSerialization",
        "propertyListWithData:options:format:error:",
        &[
            FoundationValue::Object(data),
            FoundationValue::Int(0),
            FoundationValue::GuestAddr(0),
            FoundationValue::GuestAddr(0),
        ],
    ) {
        Ok(FoundationValue::Object(id)) => id,
        _ => return (Vec::new(), None, None),
    };
    let mut schemes = Vec::new();
    let mut principal = None;
    let mut storyboard = None;
    for (key, value) in state.foundation.nsdictionary_entries(root).unwrap_or_default() {
        match state.foundation.nsstring_value(key).as_deref() {
            Some("NSPrincipalClass") => {
                principal = state.foundation.nsstring_value(value);
            }
            Some("UIMainStoryboardFile") => {
                storyboard = state.foundation.nsstring_value(value);
            }
            Some("CFBundleURLTypes") => {
                let count = state.foundation.nsarray_count(value).unwrap_or(0);
                for i in 0..count {
                    let Ok(dict) = state.foundation.nsarray_object_at(value, i) else {
                        continue;
                    };
                    for (k2, v2) in state
                        .foundation
                        .nsdictionary_entries(dict)
                        .unwrap_or_default()
                    {
                        if state.foundation.nsstring_value(k2).as_deref()
                            != Some("CFBundleURLSchemes")
                        {
                            continue;
                        }
                        let n = state.foundation.nsarray_count(v2).unwrap_or(0);
                        for j in 0..n {
                            if let Ok(s) = state.foundation.nsarray_object_at(v2, j) {
                                if let Some(s) = state.foundation.nsstring_value(s) {
                                    schemes.push(s);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (schemes, principal, storyboard)
}

/// A stable identifierForVendor for a bundle id: an FNV-1a
/// hash formatted as a version-5 UUID.
fn vendor_uuid(bundle_id: &str) -> String {
    let mut hash: u128 = 0xcbf2_9ce4_8422_2325;
    for byte in bundle_id.bytes() {
        hash ^= byte as u128;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    let mut bytes = hash.to_le_bytes();
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn launch_real_ipa_session(ipa: &[u8]) -> Result<RealAppSession, BridgeError> {
    launch_real_ipa_session_with_system(ipa, None)
}

/// Launch a real IPA against a guest system image directory:
/// framework dylibs under the directory load through the same
/// export-graph path as shipped images, so app imports bind
/// into guest code and covered selectors run as guest IMPs.
/// `None` falls back to the `IOS_RUNTIME_SYSTEM_IMAGE`
/// environment variable, then to no system image.
pub fn launch_real_ipa_session_with_system(
    ipa: &[u8],
    system_root: Option<&std::path::Path>,
) -> Result<RealAppSession, BridgeError> {
    let mut timer = PhaseTimer::new();
    let parsed = parse_ipa(ipa).map_err(|e| BridgeError::Dispatch(format!("ipa: {e}")))?;
    timer.mark("parse_ipa");
    let image = &parsed.executable_parsed;
    let file = &parsed.executable;
    // Launch phase timings (microseconds), reported on the
    // launch report and echoed when IOS_RUNTIME_TIMING is set.
    let mut launch_phases: Vec<(String, u64)> = Vec::new();
    let mut phase_mark = std::time::Instant::now();
    macro_rules! mark_phase {
        ($name:expr) => {{
            launch_phases.push((
                $name.to_string(),
                phase_mark.elapsed().as_micros() as u64,
            ));
            phase_mark = std::time::Instant::now();
        }};
    }

    // Guest data-dir lock: one live session per data
    // directory. Acquisition waits out a previous holder
    // that is going away, then refuses with the holder
    // diagnosis. The guard lives in the session, so the
    // lock is held for exactly the session's lifetime.
    let data_lock = crate::lifeline::acquire_data_dir_lock(&crate::lifeline::guest_data_dir())
        .map_err(|e| BridgeError::Dispatch(format!("{e}")))?;
    let state = Rc::new(RefCell::new(HleState::new()));
    {
        // NSUserDefaults persistence: load the sandbox
        // preferences file written by previous launches.
        let base = crate::lifeline::guest_data_dir();
        let path = base
            .join("var/mobile/Containers/Data/Application/GuestApp/Library/Preferences/defaults.txt");
        let mut state_ref = state.borrow_mut();
        if let Ok(text) = std::fs::read_to_string(&path) {
            state_ref.foundation.import_defaults(&text);
            state_ref.defaults_last_export = text;
        }
        state_ref.defaults_path = Some(path);
    }
    let mut bridge = DirectBridge::new(
        Box::new(HleDispatcher {
            state: state.clone(),
        }),
        Box::new(HleCFns {
            state: state.clone(),
        }),
    )?;
    {
        let state_ref = state.borrow();
        pre_register_classes(&mut bridge.core, &state_ref);
    }

    // Bundle resources: every entry under the .app directory,
    // keyed by bundle-relative path, so NSBundle lookups,
    // imageNamed:, and bundle fonts read real bytes. Wired
    // before initializers run, the way dyld maps the bundle
    // before +load.
    {
        let mut files: HashMap<String, Vec<u8>> = HashMap::new();
        if let Ok(archive) = ipa_loader::IpaArchive::open(ipa.to_vec()) {
            let app_prefix = if parsed.app_dir.ends_with('/') {
                parsed.app_dir.clone()
            } else {
                format!("{}/", parsed.app_dir)
            };
            for name in archive.names() {
                let Some(rel) = name.strip_prefix(app_prefix.as_str()) else {
                    continue;
                };
                if rel.is_empty() || rel.ends_with('/') {
                    continue;
                }
                if let Ok(Some(bytes)) = archive.read(name) {
                    files.insert(rel.to_string(), bytes.clone());
                    files.insert(format!("{}/{rel}", parsed.bundle_name), bytes);
                }
            }
        }
        let mut state_ref = state.borrow_mut();
        if let Some(info) = files.get("Info.plist").cloned() {
            let (schemes, principal, storyboard) = bundle_info_facts(&mut state_ref, &info);
            state_ref.uikit.wave2.app.bundle_schemes = schemes;
            state_ref.principal_class_name = principal;
            state_ref.nib.main_storyboard = storyboard;
        }
        state_ref.uikit.wave2.app.vendor_identifier = vendor_uuid(&parsed.bundle_id);
        state_ref
            .foundation
            .set_bundle(parsed.bundle_name.clone(), files.clone());
        state_ref.uikit.set_bundle_files(files);
    }
    timer.mark("bridge_setup");

    // Shipped images (embedded frameworks and dylibs): the
    // export graph resolves imports against their real
    // definitions before HLE and bulk stubs, the way dyld
    // binds the bundle's own code first.
    let (shipped_images, shipped_skipped_images) =
        discover_shipped_images(ipa, &parsed.app_dir)?;
    // Guest system images: framework dylibs from the guest
    // system image directory, bound through the same graph.
    // A shipped image with the same install name wins over
    // the system copy, the way an embedded framework shadows
    // the system one.
    let system_root_owned: Option<std::path::PathBuf> = system_root
        .map(|path| path.to_path_buf())
        .or_else(|| std::env::var_os("IOS_RUNTIME_SYSTEM_IMAGE").map(std::path::PathBuf::from));
    let (mut system_images, system_skipped_images): (Vec<ShippedImage>, Vec<String>) =
        match &system_root_owned {
            Some(root) => discover_system_images(root)?,
            None => (Vec::new(), Vec::new()),
        };
    mark_phase!("discover_system");
    system_images.retain(|system| {
        !shipped_images
            .iter()
            .any(|shipped| shipped.install_name == system.install_name)
    });
    let system_names: HashSet<String> = system_images
        .iter()
        .map(|system| system.install_name.clone())
        .collect();
    let system_image_names: Vec<String> = system_images
        .iter()
        .map(|system| system.install_name.clone())
        .collect();
    let shipped_image_names: Vec<String> = shipped_images
        .iter()
        .map(|shipped| shipped.install_name.clone())
        .collect();
    let mut all_images: Vec<ShippedImage> = Vec::new();
    all_images.extend(system_images);
    all_images.extend(shipped_images);
    let all_images = order_images(all_images);
    let mut graph = ExportGraph::new();
    // Survey stub classes are marked at registration so
    // alloc keeps host allocation for them. The image's
    // stub-classes.txt names them exactly (merged images
    // carry real guest classes beside stub remainders);
    // images without the file fall back to marking classes
    // from images exporting the census entry points.
    let stub_file_names: Vec<String> = system_root_owned
        .as_deref()
        .map(crate::guest_image::stub_class_names)
        .unwrap_or_default();
    // Prebound system image: verified manifest + patched
    // dylibs replace per-image export walks and intra-system
    // binds. Any verification failure leaves `prebind` empty
    // and the classic path runs unchanged.
    // Prebound bytes carry build-host fixup signatures; on a
    // host without FEAT_PAuth the classic path must run so
    // authenticated fixups store plain pointers and PAC
    // instructions rewrite to plain forms.
    let prebind = if guest_memory::pac::host_has_pauth() {
        system_root_owned.as_deref().and_then(|root| {
        let surviving: Vec<&ShippedImage> = all_images
            .iter()
            .filter(|s| system_names.contains(&s.install_name))
            .collect();
        load_prebind(root, &surviving)
        })
    } else {
        None
    };
    let mut stub_images: HashSet<String> = HashSet::new();
    let mut exports_cache: HashMap<String, ImageExports> = HashMap::new();
    for shipped in &all_images {
        let exports = match prebind
            .as_ref()
            .and_then(|(manifest, _)| manifest.image(&shipped.install_name))
        {
            Some(entry) => ImageExports::from_entries(
                entry.exports.clone(),
                shipped.slide,
                entry.dependencies.clone(),
            ),
            None => ImageExports::from_image(&shipped.file, &shipped.image, shipped.slide)
                .map_err(|e| {
                    BridgeError::Dispatch(format!("exports {}: {e}", shipped.install_name))
                })?,
        };
        if exports
            .entries()
            .iter()
            .any(|entry| entry.name == "_guest_survey_total")
        {
            stub_images.insert(shipped.install_name.clone());
        }
        exports_cache.insert(shipped.install_name.clone(), exports.clone());
        graph.add_image(&shipped.install_name, exports);
    }
    timer.mark("discover_images");
    mark_phase!("graph_build");
    // Symbols shipped images define: a prebound flat bind
    // whose symbol appears here re-resolves at launch,
    // because flat lookup could have landed on the shipped
    // definition instead of the system one.
    let shipped_defines: HashSet<String> = exports_cache
        .iter()
        .filter(|(name, _)| !system_names.contains(*name))
        .flat_map(|(_, exports)| {
            exports
                .entries()
                .iter()
                .filter(|entry| !entry.is_reexport())
                .map(|entry| entry.name.clone())
        })
        .collect();
    let mut bulk_bound_symbols: Vec<String> = Vec::new();
    let mut bulk_seen: HashSet<String> = HashSet::new();
    let mut shipped_bound: HashSet<String> = HashSet::new();
    let mut system_bound: HashSet<String> = HashSet::new();
    let mut shipped_reals: Vec<macho_loader::RealImage> = Vec::new();
    let mut system_fixup_us: u64 = 0;
    let mut system_map_us: u64 = 0;
    let mut shipped_fixup_us: u64 = 0;
    let mut shipped_map_us: u64 = 0;
    for shipped in &all_images {
        let image_mark = std::time::Instant::now();
        if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
            eprintln!("trace: bind {}", shipped.install_name);
        }
        let fixup_start = std::time::Instant::now();
        let deps: Vec<String> = shipped
            .image
            .dependencies
            .iter()
            .map(|dep| dep.name.clone())
            .collect();
        let prebind_entry = prebind
            .as_ref()
            .and_then(|(manifest, patched)| {
                manifest
                    .image(&shipped.install_name)
                    .map(|entry| (entry, patched.get(&shipped.install_name)))
            })
            .and_then(|(entry, patched)| patched.map(|bytes| (entry, bytes)));
        let patched = match prebind_entry {
            Some((entry, patched_bytes)) => {
                // Fast path: rebases and intra-system binds are
                // already in the patched bytes; only the
                // recorded remaining binds resolve here, with
                // the same resolver the classic path uses.
                let mut patched = patched_bytes.clone();
                for symbol in &entry.prebound_symbols {
                    system_bound.insert(symbol.clone());
                }
                let mut apply_bind = |patched: &mut Vec<u8>,
                                      bind: &crate::prebind::PrebindBind|
                 -> Result<(), BridgeError> {
                    let resolved = if bind.skip_graph
                        && !shipped_defines.contains(&bind.symbol)
                    {
                        resolve_hle_or_bulk(
                            &mut bridge.core,
                            &mut state.borrow_mut(),
                            &mut bulk_bound_symbols,
                            &mut bulk_seen,
                            &bind.symbol,
                            bind.weak,
                        )
                    } else {
                        resolve_import(
                            &graph,
                            &deps,
                            &shipped.install_name,
                            &mut bridge.core,
                            &mut state.borrow_mut(),
                            &mut bulk_bound_symbols,
                            &mut bulk_seen,
                            &mut shipped_bound,
                            &mut system_bound,
                            &system_names,
                            &bind.symbol,
                            bind.ordinal,
                            bind.weak,
                        )
                    };
                    let value = match resolved {
                        Some(address) => (address as i64).wrapping_add(bind.addend) as u64,
                        None => bind.unresolved_value,
                    };
                    let offset = bind.offset as usize;
                    let slot = patched.get_mut(offset..offset + 8).ok_or_else(|| {
                        BridgeError::Dispatch(format!(
                            "prebind bind offset {offset} out of range in {}",
                            shipped.install_name
                        ))
                    })?;
                    slot.copy_from_slice(&value.to_le_bytes());
                    Ok(())
                };
                for bind in &entry.binds {
                    apply_bind(&mut patched, bind)?;
                }
                for bind in &entry.flatbinds {
                    if shipped_defines.contains(&bind.symbol) {
                        apply_bind(&mut patched, bind)?;
                    }
                }
                patched
            }
            None => {
                let (patched, _, _) = {
                    let core_cell = RefCell::new(&mut bridge.core);
                    let bulk_cell = RefCell::new(&mut bulk_bound_symbols);
                    let bulk_seen_cell = RefCell::new(&mut bulk_seen);
                    let shipped_cell = RefCell::new(&mut shipped_bound);
                    let system_cell = RefCell::new(&mut system_bound);
                    apply_image_fixups(
                        &shipped.image,
                        &shipped.file,
                        shipped.slide,
                        &graph,
                        &deps,
                        &shipped.install_name,
                        &core_cell,
                        &state,
                        &bulk_cell,
                        &bulk_seen_cell,
                        &shipped_cell,
                        &system_cell,
                        &system_names,
                    )?
                };
                patched
            }
        };
        let fixup_us = image_mark.elapsed().as_micros() as u64;
        let mut loader = MachOLoader::with_slide(shipped.slide)
            .map_err(|e| BridgeError::Dispatch(format!("loader: {e}")))?;
        let loaded = loader.map_image(&shipped.image, &patched).map_err(|e| {
            BridgeError::Dispatch(format!("map shipped {}: {e}", shipped.install_name))
        })?;
        let real = materialize_fixed(&loaded, &loader.memory).map_err(|e| {
            BridgeError::Dispatch(format!(
                "materialize shipped {}: {e}",
                shipped.install_name
            ))
        })?;
        for segment in &real.segments {
            bridge
                .core
                .add_range(segment.guest_addr, segment.guest_addr, segment.len as u64);
            if segment.prot & 2 != 0 {
                bridge
                    .core
                    .add_writable_range(segment.guest_addr, segment.len as u64);
            }
        }
        shipped_reals.push(real);
        let total_us = image_mark.elapsed().as_micros() as u64;
        if system_names.contains(&shipped.install_name) {
            system_fixup_us += fixup_us;
            system_map_us += total_us.saturating_sub(fixup_us);
        } else {
            shipped_fixup_us += fixup_us;
            shipped_map_us += total_us.saturating_sub(fixup_us);
        }
    }
    launch_phases.push(("system_fixup".to_string(), system_fixup_us));
    launch_phases.push(("system_map".to_string(), system_map_us));
    launch_phases.push(("shipped_fixup".to_string(), shipped_fixup_us));
    launch_phases.push(("shipped_map".to_string(), shipped_map_us));
    phase_mark = std::time::Instant::now();
    if timing_enabled() {
        eprintln!(
            "TIMING images_fixup_us={} images_map_us={} images={}",
            system_fixup_us + shipped_fixup_us,
            system_map_us + shipped_map_us,
            all_images.len()
        );
    }
    timer.mark("bind_map_images");
    if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
        eprintln!("trace: all images bound+mapped, binding main");
    }

    // Bind, then map at guest addresses; retry with the next
    // slide when MAP_FIXED_NOREPLACE finds an address taken.
    let mut bound_symbols = 0usize;
    let mut unresolved_symbols: Vec<String> = Vec::new();
    let mut chosen: Option<(u64, macho_loader::RealImage)> = None;
    let main_deps: Vec<String> = image
        .dependencies
        .iter()
        .map(|dep| dep.name.clone())
        .collect();
    let mut main_fixup_us = 0u64;
    let mut main_map_us = 0u64;
    for slide in [0u64, 0x1000_0000, 0x2000_0000, 0x4000_0000] {
        let fixup_start = std::time::Instant::now();
        let (patched, bound, unresolved) = {
            let core_cell = RefCell::new(&mut bridge.core);
            let bulk_cell = RefCell::new(&mut bulk_bound_symbols);
            let bulk_seen_cell = RefCell::new(&mut bulk_seen);
            let shipped_cell = RefCell::new(&mut shipped_bound);
            let system_cell = RefCell::new(&mut system_bound);
            apply_image_fixups(
                image,
                file,
                slide,
                &graph,
                &main_deps,
                "",
                &core_cell,
                &state,
                &bulk_cell,
                &bulk_seen_cell,
                &shipped_cell,
                &system_cell,
                &system_names,
            )?
        };
        main_fixup_us += fixup_start.elapsed().as_micros() as u64;
        let map_start = std::time::Instant::now();
        let mut loader = MachOLoader::with_slide(slide)
            .map_err(|e| BridgeError::Dispatch(format!("loader: {e}")))?;
        let loaded = loader
            .map_image(image, &patched)
            .map_err(|e| BridgeError::Dispatch(format!("map_image: {e}")))?;
        let materialized = materialize_fixed(&loaded, &loader.memory);
        main_map_us += map_start.elapsed().as_micros() as u64;
        match materialized {
            Ok(real) => {
                bound_symbols = bound;
                unresolved_symbols = unresolved;
                chosen = Some((slide, real));
                break;
            }
            Err(_) => continue,
        }
    }
    let (slide, real) = chosen.ok_or_else(|| {
        BridgeError::Dispatch("could not map the executable at any slide".into())
    })?;
    mark_phase!("main_bind");
    for segment in &real.segments {
        bridge
            .core
            .add_range(segment.guest_addr, segment.guest_addr, segment.len as u64);
        if segment.prot & 2 != 0 {
            bridge
                .core
                .add_writable_range(segment.guest_addr, segment.len as u64);
        }
    }
    if timing_enabled() {
        eprintln!("TIMING main_fixup_us={main_fixup_us} main_map_us={main_map_us}");
    }
    timer.mark("bind_map_main");
    // Guest classes from every image, dependencies first,
    // so a framework superclass is realized before the main
    // executable's subclasses.
    let mut categories_merged = 0usize;
    for shipped in &all_images {
        let is_stub_image =
            stub_file_names.is_empty() && stub_images.contains(&shipped.install_name);
        // Stub marking diffs guest registrations, not class
        // names: UIKit/Foundation stub classes overwrite HLE
        // class entries of the same name, so a name diff
        // would miss exactly the classes that need marking.
        let before: HashSet<String> = if is_stub_image {
            bridge
                .core
                .class_names()
                .into_iter()
                .filter(|name| bridge.core.is_guest_class(name))
                .collect()
        } else {
            HashSet::new()
        };
        if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
            eprintln!("trace: register classes {}", shipped.install_name);
        }
        bridge
            .core
            .register_guest_classes(&shipped.image, shipped.slide)?;
        bridge
            .core
            .register_guest_protocols(&shipped.image, shipped.slide)?;
        if is_stub_image {
            let mut state_ref = state.borrow_mut();
            for name in bridge.core.class_names() {
                if bridge.core.is_guest_class(&name) && !before.contains(&name) {
                    state_ref.stub_classes.insert(name);
                }
            }
        }
        categories_merged += bridge
            .core
            .register_guest_categories(&shipped.image, shipped.slide)?;
    }
    if !stub_file_names.is_empty() {
        let mut state_ref = state.borrow_mut();
        for name in &stub_file_names {
            if bridge.core.is_guest_class(name) {
                state_ref.stub_classes.insert(name.clone());
            }
        }
    }
    bridge.core.register_guest_classes(image, slide)?;
    bridge.core.register_guest_protocols(image, slide)?;
    categories_merged += bridge.core.register_guest_categories(image, slide)?;
    timer.mark("register_classes");
    mark_phase!("class_register");
    if std::env::var_os("IOS_RUNTIME_TIMING").is_some() {
        for (name, micros) in &launch_phases {
            eprintln!("timing: {name} {micros}us");
        }
        if let Some((manifest, _)) = &prebind {
            eprintln!(
                "timing: prebind images={} prebound_slots={} remaining_binds={}",
                manifest.images.len(),
                manifest.prebound_bind_count(),
                manifest.remaining_bind_count()
            );
        }
    }

    // libSystem bridge wiring: dyld image registry (main
    // executable first, then load order), dlopen/dlsym export
    // maps, and the launch facts the bridge reads (system
    // root, progname, stack, argc/argv, mach header).
    {
        let text_vmaddr = |img: &macho_parser::MachOImage| {
            img.segments
                .iter()
                .find(|s| s.name == "__TEXT")
                .or_else(|| img.segments.first())
                .map(|s| s.vmaddr)
                .unwrap_or(0)
        };
        let mut dyld_images: Vec<objc_runtime::direct::DyldImageInfo> = Vec::new();
        let main_header = text_vmaddr(image) + slide;
        let (_, main_span) = image_span(image);
        let main_name_addr = {
            let name = parsed.executable_name.clone();
            let addr = bridge.core.data_alloc(name.len() + 1, 1);
            let mut bytes = name.as_bytes().to_vec();
            bytes.push(0);
            bridge.core.write_bytes(addr, &bytes).ok();
            addr
        };
        dyld_images.push(objc_runtime::direct::DyldImageInfo {
            name: parsed.executable_name.clone(),
            name_addr: main_name_addr,
            header: main_header,
            slide,
            end: main_header + main_span,
        });
        for shipped in &all_images {
            let header = text_vmaddr(&shipped.image) + shipped.slide;
            let (_, span) = image_span(&shipped.image);
            let name_addr = {
                let addr = bridge.core.data_alloc(shipped.install_name.len() + 1, 1);
                let mut bytes = shipped.install_name.as_bytes().to_vec();
                bytes.push(0);
                bridge.core.write_bytes(addr, &bytes).ok();
                addr
            };
            dyld_images.push(objc_runtime::direct::DyldImageInfo {
                name: shipped.install_name.clone(),
                name_addr,
                header,
                slide: shipped.slide,
                end: header + span,
            });
        }
        bridge.core.dyld_images = dyld_images;

        let mut dl_flat: HashMap<String, u64> = HashMap::new();
        let mut dl_by_image: HashMap<String, HashMap<String, u64>> = HashMap::new();
        let mut add_exports = |name: &str,
                               data: &[u8],
                               img: &macho_parser::MachOImage,
                               img_slide: u64,
                               flat: &mut HashMap<String, u64>,
                               by_image: &mut HashMap<String, HashMap<String, u64>>| {
            // The graph phase already walked (or, on the
            // prebind fast path, loaded) every shipped/system
            // image's exports; reuse them instead of walking
            // each trie a second time.
            let cached = exports_cache.get(name).cloned();
            let exports = match cached {
                Some(exports) => Ok(exports),
                None => ImageExports::from_image(data, img, img_slide),
            };
            if let Ok(exports) = exports {
                let mut map: HashMap<String, u64> = HashMap::new();
                for entry in exports.entries() {
                    if entry.is_reexport() {
                        continue;
                    }
                    let addr = if entry.kind == macho_parser::ExportSymbolKind::Absolute {
                        entry.address
                    } else {
                        img_slide + entry.address
                    };
                    map.insert(entry.name.clone(), addr);
                    flat.entry(entry.name.clone()).or_insert(addr);
                }
                by_image.insert(name.to_string(), map);
            }
        };
        add_exports(
            &parsed.executable_name,
            file,
            image,
            slide,
            &mut dl_flat,
            &mut dl_by_image,
        );
        for shipped in &all_images {
            add_exports(
                &shipped.install_name,
                &shipped.file,
                &shipped.image,
                shipped.slide,
                &mut dl_flat,
                &mut dl_by_image,
            );
        }
        let mut sections: HashMap<(u64, String, String), (u64, u64)> = HashMap::new();
        let mut segments: HashMap<(u64, String), (u64, u64, u64, u32, u32)> = HashMap::new();
        let mut add_layout = |header: u64,
                              img: &macho_parser::MachOImage,
                              img_slide: u64,
                              sections: &mut HashMap<(u64, String, String), (u64, u64)>,
                              segments: &mut HashMap<(u64, String), (u64, u64, u64, u32, u32)>| {
            for segment in &img.segments {
                segments.insert(
                    (header, segment.name.clone()),
                    (
                        segment.vmaddr + img_slide,
                        segment.vmsize,
                        segment.fileoff,
                        segment.initprot,
                        segment.sections.len() as u32,
                    ),
                );
                for section in &segment.sections {
                    sections.insert(
                        (header, segment.name.clone(), section.name.clone()),
                        (section.addr + img_slide, section.size),
                    );
                }
            }
        };
        add_layout(main_header, image, slide, &mut sections, &mut segments);
        for shipped in &all_images {
            let header = text_vmaddr(&shipped.image) + shipped.slide;
            add_layout(header, &shipped.image, shipped.slide, &mut sections, &mut segments);
        }
        let mut state_ref = state.borrow_mut();
        state_ref.libsys.set_image_layout(sections, segments);
        state_ref.libsys.set_dl_maps(dl_flat, dl_by_image);
        state_ref.libsys.system_root = system_root_owned.clone();
        state_ref.libsys.progname = parsed.executable_name.clone();
        state_ref.libsys.mach_header = main_header;
    }

    let mut category_count = 0usize;
    let mut initializers: Vec<u64> = Vec::new();
    let collect_image_facts = |core: &BridgeCore,
                                   img: &macho_parser::MachOImage,
                                   img_slide: u64,
                                   category_count: &mut usize,
                                   initializers: &mut Vec<u64>| {
        // __init_offsets entries are u32 offsets from the
        // __TEXT segment vmaddr (the modern initializer
        // table the Swift runtime dylibs use instead of
        // __mod_init_func).
        let text_base = img
            .segments
            .iter()
            .find(|s| s.name == "__TEXT")
            .or_else(|| img.segments.first())
            .map(|s| s.vmaddr)
            .unwrap_or(0);
        for segment in &img.segments {
            for section in &segment.sections {
                if section.name == "__objc_catlist" {
                    *category_count += (section.size / 8) as usize;
                }
                if section.name == "__mod_init_func" {
                    for i in 0..section.size / 8 {
                        // Initializer pointers may carry PAC
                        // from signed fixups; the host calls
                        // the canonical address.
                        if let Ok(addr) = core.read_ptr(section.addr + img_slide + i * 8) {
                            initializers.push(addr);
                        }
                    }
                }
                if section.name == "__init_offsets" {
                    if let Ok(bytes) =
                        core.read_bytes(section.addr + img_slide, section.size as usize)
                    {
                        for chunk in bytes.chunks_exact(4) {
                            let offset =
                                u32::from_le_bytes(chunk.try_into().unwrap()) as u64;
                            initializers.push(text_base + img_slide + offset);
                        }
                    }
                }
            }
        }
    };
    for shipped in &all_images {
        let before = initializers.len();
        collect_image_facts(
            &bridge.core,
            &shipped.image,
            shipped.slide,
            &mut category_count,
            &mut initializers,
        );
        if std::env::var_os("IOS_RUNTIME_TRACE").is_some() {
            for init in &initializers[before..] {
                eprintln!(
                    "trace: initializer {init:#x} from {} (slide {:#x})",
                    shipped.install_name, shipped.slide
                );
            }
        }
    }
    collect_image_facts(
        &bridge.core,
        image,
        slide,
        &mut category_count,
        &mut initializers,
    );

    let stack = RealMapping::new_stack(4 * 1024 * 1024)?;
    let stack_base = stack.as_ptr() as u64;
    let stack_top = stack_base + stack.len() as u64;
    bridge
        .core
        .add_range(stack_base, stack_base, stack.len() as u64);
    bridge
        .core
        .add_writable_range(stack_base, stack.len() as u64);
    let entry = real.entry_host as u64;
    let (mut entry_state, stack_bytes) = build_entry_state(
        entry,
        stack_top,
        &[parsed.executable_name.clone()],
        &[],
        0,
    )?;
    bridge.core.write_bytes(entry_state.sp, &stack_bytes)?;
    let (argc, argv_ptr, envp_ptr, apple_ptr) = (
        entry_state.x(0),
        entry_state.x(1),
        entry_state.x(2),
        entry_state.x(3),
    );
    {
        let mut state_ref = state.borrow_mut();
        state_ref.libsys.stack_base = stack_base;
        state_ref.libsys.stack_size = stack.len() as u64;
        state_ref.libsys.argc = argc;
        state_ref.libsys.argv = argv_ptr;
    }
    let (shim, _ret) = bridge.core.entry_shim(entry);
    entry_state.pc = shim;
    timer.mark("libsys_wiring");
    let dispatches_before_run = bridge.core.calls;

    let _guard = bridge.activate();
    let mut initializers_run = 0usize;
    let mut executed = true;
    for &init in &initializers {
        match bridge
            .core
            .call_guest_fn(init, &[argc, argv_ptr, envp_ptr, apple_ptr], &[])
        {
            Ok(_) => initializers_run += 1,
            Err(BridgeError::Executor(native_executor::ExecutorError::UnsupportedHost {
                ..
            })) => {
                executed = false;
                break;
            }
            Err(e) => {
                bridge.core.fatal = Some(format!("initializer 0x{init:x}: {e}"));
                break;
            }
        }
        if bridge.core.fatal.is_some() {
            break;
        }
    }
    let mut main_return = None;
    if executed && bridge.core.fatal.is_none() {
        match enter_guest(&mut entry_state) {
            Ok(ret) => main_return = Some(ret),
            Err(native_executor::ExecutorError::UnsupportedHost { .. }) => {
                executed = false;
            }
            Err(e) => {
                bridge.core.fatal = Some(format!("guest entry: {e}"));
            }
        }
    }
    // Guest exit(): the bridge redirected the return to the
    // entry shim and recorded the code. Run atexit handlers
    // (unless _exit), then report the exit code as main's
    // return.
    {
        let exit = {
            let state_ref = state.borrow();
            state_ref
                .libsys
                .exit_code
                .map(|code| (code, state_ref.libsys.exit_skip_atexit))
        };
        if let Some((code, skip_atexit)) = exit {
            if executed && !skip_atexit {
                let handlers = state.borrow_mut().libsys.take_atexit();
                for (handler, arg) in handlers {
                    if handler != 0 {
                        let _ = bridge.core.call_guest_fn(handler, &[arg], &[]);
                    }
                }
            }
            main_return = Some(code);
            bridge.core.fatal = None;
        }
        let mut state_ref = state.borrow_mut();
        let HleState { libsys, log_lines, .. } = &mut *state_ref;
        libsys.flush_partials(log_lines);
    }
    timer.mark("guest_run");
    let guest_run_dispatches = bridge.core.calls - dispatches_before_run;

    let state_ref = state.borrow();
    let main_record = state_ref.main_record.clone();
    // Placeholder classes the app actually referenced (bound
    // class refs with no routing), not the whole pre-registered
    // registry surface.
    let mut placeholder_classes: Vec<String> = state_ref.placeholders.iter().cloned().collect();
    placeholder_classes.sort();
    let guest_classes: Vec<String> = bridge
        .core
        .class_names()
        .into_iter()
        .filter(|name| bridge.core.is_guest_class(name))
        .collect();
    let (selector_census, bulk_trap_hits) = crate::audit::census_from_core(&bridge.core);
    bulk_bound_symbols.sort();
    let window_handle = if state_ref.guest_window_handle != 0 {
        // Guest UIKit dylib window: the mirror handle is the
        // session window (guest addresses do not resolve
        // through lookup_object).
        state_ref.guest_window_handle
    } else if state_ref.app_window_addr != 0 {
        bridge
            .core
            .lookup_object(state_ref.app_window_addr)
            .map(|(_, handle)| handle)
            .unwrap_or(0)
    } else {
        0
    };
    // The guest app made its window key and visible with a
    // root controller installed. The root may be a guest
    // controller or an HLE container (tab/nav) hosting guest
    // controllers.
    let host_root_present = window_handle != 0
        && state_ref
            .uikit
            .windows
            .get(&uikit::WindowId(window_handle as u32))
            .map(|w| w.root_view_controller.is_some())
            .unwrap_or(false);
    let guest_window_present = window_handle != 0
        && (host_root_present
            || (state_ref.root_controller_addr != 0
                && matches!(
                    bridge.core.resolve_receiver(state_ref.root_controller_addr),
                    Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { .. })
                )));
    let report = RealLaunchReport {
        bundle_id: parsed.bundle_id.clone(),
        delegate_class_name: main_record
            .as_ref()
            .and_then(|r| r.delegate_class_name.clone()),
        principal_class_name: main_record
            .as_ref()
            .and_then(|r| r.principal_class_name.clone()),
        argc: main_record.as_ref().map(|r| r.argc).unwrap_or(0),
        argv0: main_record.as_ref().and_then(|r| r.argv0.clone()),
        initializers_found: initializers.len(),
        initializers_run,
        bound_symbols,
        unresolved_symbols,
        placeholder_classes,
        guest_classes,
        category_count,
        unknown_dispatches: bridge.core.unknown_dispatches.clone(),
        traps: bridge.core.traps.clone(),
        fatal: bridge.core.fatal.clone(),
        main_return,
        executed,
        dispatch_count: bridge.core.calls,
        lifecycle_log: state_ref
            .app
            .lifecycle_log()
            .iter()
            .map(|s| s.to_string())
            .collect(),
        log_lines: state_ref.log_lines.clone(),
        bulk_bound_symbols,
        selector_census,
        bulk_trap_hits,
        bundle_name: parsed.bundle_name.clone(),
        version: parsed.version.clone(),
        categories_merged,
        guest_imp_calls: bridge.core.guest_imp_calls,
        guest_delegate_instantiated: state_ref.app_delegate_addr != 0,
        guest_window_present,
        shipped_images: shipped_image_names,
        shipped_bound_symbols: {
            let mut bound: Vec<String> = shipped_bound.into_iter().collect();
            bound.sort();
            bound
        },
        shipped_skipped_images,
        system_images: system_image_names,
        system_bound_symbols: {
            let mut bound: Vec<String> = system_bound.into_iter().collect();
            bound.sort();
            bound
        },
        system_skipped_images,
        guest_imp_dispatches: aggregate_dispatch_routes(&bridge.core).0,
        host_dispatches: aggregate_dispatch_routes(&bridge.core).1,
        guest_open_paths: state_ref.libsys.open_paths.clone(),
        timing_phases: timer.phases.clone(),
        launch_total_us: timer.total_us(),
        guest_run_dispatches,
        launch_phases,
        prebind_stats: prebind.as_ref().map(|(manifest, _)| {
            let surviving: Vec<&crate::prebind::PrebindImage> = manifest
                .images
                .iter()
                .filter(|i| system_names.contains(&i.install_name))
                .collect();
            (
                surviving.len(),
                surviving.iter().map(|i| i.prebound_slots).sum(),
                surviving.iter().map(|i| i.binds.len()).sum(),
            )
        }),
    };
    if timing_enabled() {
        let guest_total: u64 = report.guest_imp_dispatches.iter().map(|(_, _, n)| *n).sum();
        let host_total: u64 = report.host_dispatches.iter().map(|(_, _, n)| *n).sum();
        eprintln!(
            "TIMING launch_total_us={} dispatches={} guest_run_dispatches={} guest_imp={} host={}",
            report.launch_total_us, report.dispatch_count, report.guest_run_dispatches,
            guest_total, host_total
        );
        for (class, selector, n) in report.host_dispatches.iter().take(20) {
            eprintln!("TIMING host_top {class} {selector} {n}");
        }
    }
    drop(state_ref);
    Ok(RealAppSession {
        bridge,
        state,
        _data_lock: data_lock,
        _stack: stack,
        _image: real,
        _shipped_images: shipped_reals,
        window_handle,
        window_is_guest: guest_window_present,
        guest_presses: 0,
        report,
        first_frame_us: 0,
        frames_rendered: 0,
        frame_total_us: 0,
        frame_dispatches: 0,
        present_canvas: crate::damage_present::PresentCanvas::default(),
    })
}

// --- UIKit pending-event drain ---

/// Call a guest or bridge-object method with integer and
/// float arguments through the full dispatch chain. Missing
/// optional delegate methods resolve to a zero result.
pub(crate) fn guest_call_full(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    selector: &str,
    int_args: &[u64],
    float_args: &[f64],
) -> Result<MsgSendResult, BridgeError> {
    if addr == 0 {
        return Ok(MsgSendResult::Value(0));
    }
    let class = core
        .lookup_object(addr)
        .map(|(class, _)| class)
        .or_else(|| match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
                Some(class)
            }
            Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => Some(name),
            _ => None,
        })
        .unwrap_or_else(|| "NSObject".to_string());
    let mut ints = [0u64; 6];
    for (i, arg) in int_args.iter().take(6).enumerate() {
        ints[i] = *arg;
    }
    let mut floats = [0u128; 8];
    for (i, arg) in float_args.iter().take(8).enumerate() {
        floats[i] = arg.to_bits() as u128;
    }
    let call = MsgCall {
        class,
        is_class_method: false,
        object: None,
        object_addr: addr,
        selector: selector.to_string(),
        args: MsgSendArgs {
            ints,
            floats,
            stack: [0; 8],
        },
        super_class: None,
        stret_dest: 0,
    };
    match dispatch_call(cell, core, &call) {
        Err(BridgeError::UnknownSelector { .. }) => Ok(MsgSendResult::Value(0)),
        other => other,
    }
}

/// Whether the object at `addr` implements a selector (guest
/// IMP, or a routed host class declaring it).
fn object_implements(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    addr: u64,
    selector: &str,
) -> bool {
    if addr == 0 {
        return false;
    }
    let class = match core.lookup_object(addr) {
        Some((class, _)) => class,
        None => match core.resolve_receiver(addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => class,
            _ => return false,
        },
    };
    let mut current = Some(class);
    for _ in 0..64 {
        let Some(name) = current else { return false };
        if core.guest_imp_in_class(&name, selector, false).is_some() {
            return true;
        }
        {
            let state = cell.borrow();
            if uikit_method_types(&state, &name, selector).is_some() {
                return true;
            }
        }
        current = core.superclass_name(&name).map(|s| s.to_string());
    }
    false
}

/// Deliver one target/action pair: to the target when set,
/// else up the responder chain from the sender (the first
/// responder implementing the action wins; the app delegate
/// is the last stop). Returns whether a handler ran.
fn deliver_action(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    sender: uikit::ViewId,
    target: u64,
    action: &str,
) -> bool {
    let sender_addr = {
        let state = cell.borrow();
        addr_for_handle(&state, core, sender.0 as u64)
    };
    if target != 0 {
        let target_addr = {
            let state = cell.borrow();
            raw_ref_addr(&state, core, target)
        };
        return deliver_action_to(cell, core, target_addr, action, sender_addr);
    }
    // Nil target: walk the responder chain.
    let mut current = sender.0 as u64;
    for _ in 0..256 {
        let (next, candidate_addr) = {
            let state = cell.borrow();
            let next = state.uikit.next_responder(current);
            let candidate = if current == uikit::wave2::misc::APP_HANDLE {
                state.app_delegate_addr
            } else {
                addr_for_handle(&state, core, current)
            };
            (next, candidate)
        };
        if candidate_addr != 0 && object_implements(cell, core, candidate_addr, action) {
            return deliver_action_to(cell, core, candidate_addr, action, sender_addr);
        }
        if next == 0 || next == current {
            return false;
        }
        current = next;
    }
    false
}

/// Send one action selector to a resolved target address
/// through the dispatch chain. A handler that runs counts
/// as delivered; an unimplemented action records a census
/// miss and delivers nothing.
fn deliver_action_to(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    target_addr: u64,
    action: &str,
    sender_addr: u64,
) -> bool {
    if target_addr == 0 {
        return false;
    }
    let class = core
        .lookup_object(target_addr)
        .map(|(class, _)| class)
        .or_else(|| match core.resolve_receiver(target_addr) {
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) => {
                Some(class)
            }
            Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => Some(name),
            _ => None,
        })
        .unwrap_or_else(|| "NSObject".to_string());
    let call = MsgCall {
        class,
        is_class_method: false,
        object: None,
        object_addr: target_addr,
        selector: action.to_string(),
        args: MsgSendArgs {
            ints: [sender_addr, 0, 0, 0, 0, 0],
            floats: [0; 8],
            stack: [0; 8],
        },
        super_class: None,
        stret_dest: 0,
    };
    match dispatch_call(cell, core, &call) {
        Ok(_) => true,
        Err(BridgeError::UnknownSelector { class, selector }) => {
            core.unknown_dispatches.push((class, selector));
            false
        }
        Err(BridgeError::UnknownClass(name)) => {
            core.unknown_dispatches.push((name, action.to_string()));
            false
        }
        Err(_) => false,
    }
}

/// Run a guest block with one object argument (or none).
fn run_guest_block(core: &mut BridgeCore, block: u64, arg: Option<u64>) -> Result<u64, BridgeError> {
    if block == 0 {
        return Ok(0);
    }
    let copied = core.copy_block(block)?;
    let args: &[u64] = match &arg {
        Some(value) => std::slice::from_ref(value),
        None => &[],
    };
    core.call_guest_block(copied, args, &[])
}

/// Drain UIKit pending events and fired control actions to
/// guest code. Returns how many TouchUpInside deliveries
/// reached a handler. Reentrant drains return at once; the
/// outer loop runs until the queues stay empty.
pub(crate) fn drain_uikit_pending(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore) -> usize {
    {
        // Materialize guest defaults values (guest NSArray /
        // NSString) into foundation values so they persist.
        let entries = cell.borrow().foundation.defaults_entries();
        for (suite, key, id) in entries {
            let addr = cell.borrow().foundation.external_addr(id);
            let Some(addr) = addr.filter(|a| *a != 0) else {
                continue;
            };
            if let Some(elements) = guest_array_elements(core, addr) {
                let mut strings: Vec<String> = Vec::new();
                let mut complete = true;
                for el in &elements {
                    let text = guest_string_value(core, *el).or_else(|| {
                        let mut state_ref = cell.borrow_mut();
                        let id = state_ref.foundation_id_of(core, *el)?;
                        state_ref.foundation.nsstring_value(id)
                    });
                    match text {
                        Some(text) => strings.push(text),
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                let strings = complete.then_some(strings);
                if let Some(strings) = strings {
                    let mut state_ref = cell.borrow_mut();
                    let array = state_ref.foundation.make_string_array(&strings);
                    state_ref.foundation.set_default_value(&suite, &key, array);
                }
            } else if let Some(text) = guest_string_value(core, addr) {
                let mut state_ref = cell.borrow_mut();
                let string = state_ref.foundation.make_string(text.clone());
                state_ref.foundation.set_default_value(&suite, &key, string);
            }
        }
    }
    {
        // Persist NSUserDefaults when the app changed them.
        let mut state_ref = cell.borrow_mut();
        if let Some(path) = state_ref.defaults_path.clone() {
            let exported = state_ref.foundation.export_defaults();
            if exported != state_ref.defaults_last_export {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if std::fs::write(&path, &exported).is_ok() {
                    state_ref.defaults_last_export = exported;
                }
            }
        }
    }
    {
        let mut state = cell.borrow_mut();
        if state.uikit_draining {
            return 0;
        }
        state.uikit_draining = true;
    }
    let mut presses = 0usize;
    for _round in 0..64 {
        let (events, fired) = {
            let mut state = cell.borrow_mut();
            (
                std::mem::take(&mut state.uikit.wave2.pending_events),
                state.uikit.take_fired_actions(),
            )
        };
        if events.is_empty() && fired.is_empty() {
            break;
        }
        for action in &fired {
            sync_guest_view_state(cell, core, action.button);
            if deliver_action(cell, core, action.button, action.target, &action.action)
                && action.events & TOUCH_UP_INSIDE != 0
            {
                presses += 1;
            }
        }
        for event in events {
            if let Some(view) = event_view(&event) {
                sync_guest_view_state(cell, core, view);
            }
            deliver_wave2_event(cell, core, event);
        }
    }
    cell.borrow_mut().uikit_draining = false;
    presses
}

/// Deliver one UIKit event to guest code.
fn deliver_wave2_event(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    event: uikit::wave2::Wave2Event,
) {
    use uikit::wave2::Wave2Event as E;
    let view_addr = |cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId| {
        let state = cell.borrow();
        addr_for_handle(&state, core, view.0 as u64)
    };
    let controller_addr =
        |cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, cid: uikit::ControllerId| {
            let state = cell.borrow();
            addr_for_handle(&state, core, cid.0 as u64)
        };
    let delegate_addr = |cell: &Rc<RefCell<HleState>>,
                         core: &mut BridgeCore,
                         reference: uikit::wave2::ObjRef| {
        let state = cell.borrow();
        objref_addr(&state, core, reference)
    };
    match event {
        E::Action { sender, target, action } => {
            deliver_action(cell, core, sender, target, &action);
        }
        E::Animate { block, completion, .. } => {
            let _ = run_guest_block(core, block, None);
            let _ = run_guest_block(core, completion, Some(1));
        }
        E::BlockWithArg { block, arg } => {
            let arg_addr = {
                let state = cell.borrow();
                if state.uikit.handle_class(arg).is_some()
                    || guest_addr_for_handle(&state, arg).is_some()
                {
                    addr_for_handle(&state, core, arg)
                } else {
                    arg
                }
            };
            let _ = run_guest_block(core, block, Some(arg_addr));
        }
        E::ViewDidLoad { controller } => {
            let addr = controller_addr(cell, core, controller);
            let loaded = cell.borrow().guest_views_loaded.contains(&addr);
            if addr != 0 && !loaded && core.lookup_object(addr).is_none() {
                let _ = drive_guest_view_load(cell, core, addr);
            }
        }
        E::ViewWillAppear { controller, animated } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewWillAppear:", &[animated as u64], &[]);
        }
        E::ViewDidAppear { controller, animated } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewDidAppear:", &[animated as u64], &[]);
        }
        E::ViewWillDisappear { controller, animated } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewWillDisappear:", &[animated as u64], &[]);
        }
        E::ViewDidDisappear { controller, animated } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewDidDisappear:", &[animated as u64], &[]);
        }
        E::ViewWillLayoutSubviews { controller } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewWillLayoutSubviews", &[], &[]);
        }
        E::ViewDidLayoutSubviews { controller } => {
            let addr = controller_addr(cell, core, controller);
            let _ = guest_call_full(cell, core, addr, "viewDidLayoutSubviews", &[], &[]);
        }
        E::WillMoveToParent { controller, parent } => {
            let addr = controller_addr(cell, core, controller);
            let parent_addr = parent
                .map(|p| controller_addr(cell, core, p))
                .unwrap_or(0);
            let _ = guest_call_full(cell, core, addr, "willMoveToParentViewController:", &[parent_addr], &[]);
        }
        E::DidMoveToParent { controller, parent } => {
            let addr = controller_addr(cell, core, controller);
            let parent_addr = parent
                .map(|p| controller_addr(cell, core, p))
                .unwrap_or(0);
            let _ = guest_call_full(cell, core, addr, "didMoveToParentViewController:", &[parent_addr], &[]);
        }
        E::PresentationFinished { completion, .. } => {
            let _ = run_guest_block(core, completion, None);
        }
        E::NavWillShow { nav, controller } => {
            let (delegate, nav_addr, controller_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .nav_ext
                    .get(&nav)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, nav.0 as u64),
                    addr_for_handle(&state, core, controller.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "navigationController:willShowViewController:animated:", &[nav_addr, controller_addr, 1], &[]);
        }
        E::NavDidShow { nav, controller } => {
            let (delegate, nav_addr, controller_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .nav_ext
                    .get(&nav)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, nav.0 as u64),
                    addr_for_handle(&state, core, controller.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "navigationController:didShowViewController:animated:", &[nav_addr, controller_addr, 1], &[]);
        }
        E::TabDidSelect { tab, controller } => {
            let (delegate, tab_addr, controller_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .tab_ext
                    .get(&tab)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, tab.0 as u64),
                    addr_for_handle(&state, core, controller.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "tabBarController:didSelectViewController:", &[tab_addr, controller_addr], &[]);
        }
        E::SplitDisplayChanged { split } => {
            let (delegate, split_addr, mode) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .split_ext
                    .get(&split)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, split.0 as u64),
                    uikit::wave2::containers::split_display_mode(
                        &state.uikit,
                        split,
                        state
                            .uikit
                            .controllers
                            .get(&uikit::ControllerId(split.0))
                            .and_then(|c| c.view)
                            .and_then(|v| state.uikit.views.get(&v))
                            .map(|v| v.frame.width())
                            .unwrap_or(1024.0),
                    ),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "splitViewController:willChangeToDisplayMode:", &[split_addr, mode as u64], &[]);
        }
        E::PageDidFinish { page, completed } => {
            let (delegate, page_addr, empty) = {
                let mut state = cell.borrow_mut();
                let delegate = state
                    .uikit
                    .wave2
                    .page_controller_ext
                    .get(&page)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                let empty_id = state.foundation.nsarray(&[]);
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, page.0 as u64),
                    state.addr_of(core, empty_id),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "pageViewController:didFinishAnimating:previousViewControllers:transitionCompleted:", &[page_addr, 0, empty, completed as u64], &[]);
        }
        E::ScrollDidScroll { view } => {
            scroll_delegate_call(cell, core, view, "scrollViewDidScroll:", &[], &[]);
        }
        E::ScrollWillBeginDragging { view } => {
            scroll_delegate_call(cell, core, view, "scrollViewWillBeginDragging:", &[], &[]);
        }
        E::ScrollDidEndDragging { view, decelerate } => {
            scroll_delegate_call(cell, core, view, "scrollViewDidEndDragging:willDecelerate:", &[decelerate as u64], &[]);
        }
        E::ScrollDidEndDecelerating { view } => {
            scroll_delegate_call(cell, core, view, "scrollViewDidEndDecelerating:", &[], &[]);
        }
        E::ScrollDidZoom { view } => {
            scroll_delegate_call(cell, core, view, "scrollViewDidZoom:", &[], &[]);
        }
        E::ScrollWillBeginZooming { view } => {
            let addr = view_addr(cell, core, view);
            scroll_delegate_call(cell, core, view, "scrollViewWillBeginZooming:withView:", &[addr], &[]);
        }
        E::ScrollDidEndZooming { view, scale } => {
            let addr = view_addr(cell, core, view);
            scroll_delegate_call(cell, core, view, "scrollViewDidEndZooming:withView:atScale:", &[addr], &[scale]);
        }
        E::TableDidSelect { view, section, row } => {
            table_delegate_call(cell, core, view, "tableView:didSelectRowAtIndexPath:", section, row, true);
        }
        E::TableDidDeselect { view, section, row } => {
            table_delegate_call(cell, core, view, "tableView:didDeselectRowAtIndexPath:", section, row, true);
        }
        E::TableWillDisplayCell { view, section, row } => {
            table_delegate_call(cell, core, view, "tableView:willDisplayCell:forRowAtIndexPath:", section, row, false);
        }
        E::TableDidEndDisplayingCell { view, section, row } => {
            table_delegate_call(cell, core, view, "tableView:didEndDisplayingCell:forRowAtIndexPath:", section, row, false);
        }
        E::CollectionDidSelect { view, section, item } => {
            collection_delegate_call(cell, core, view, "collectionView:didSelectItemAtIndexPath:", section, item, true);
        }
        E::CollectionDidDeselect { view, section, item } => {
            collection_delegate_call(cell, core, view, "collectionView:didDeselectItemAtIndexPath:", section, item, true);
        }
        E::CollectionWillDisplayCell { view, section, item } => {
            collection_delegate_call(cell, core, view, "collectionView:willDisplayCell:forItemAtIndexPath:", section, item, false);
        }
        E::CollectionDidEndDisplayingCell { view, section, item } => {
            collection_delegate_call(cell, core, view, "collectionView:didEndDisplayingCell:forItemAtIndexPath:", section, item, false);
        }
        E::PickerDidSelect { view, row, component } => {
            let (delegate, picker_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .picker_ext
                    .get(&view)
                    .map(|ext| ext.delegate)
                    .unwrap_or(0);
                let delegate_addr = if delegate != 0 && core.lookup_object(delegate).is_none() {
                    delegate
                } else {
                    addr_for_handle(&state, core, delegate)
                };
                (delegate_addr, addr_for_handle(&state, core, view.0 as u64))
            };
            let _ = guest_call_full(cell, core, delegate, "pickerView:didSelectRow:inComponent:", &[picker_addr, row as u64, component as u64], &[]);
        }
        E::AlertActionChosen { action, .. } => {
            let (block, action_addr) = {
                let state = cell.borrow();
                let block = state
                    .uikit
                    .wave2
                    .alert_actions
                    .get(&action)
                    .map(|a| a.handler_block)
                    .unwrap_or(0);
                (block, addr_for_handle(&state, core, action))
            };
            let _ = run_guest_block(core, block, Some(action_addr));
        }
        E::MenuActionChosen { action } => {
            let (block, action_addr) = {
                let state = cell.borrow();
                let block = state
                    .uikit
                    .wave2
                    .menu_elements
                    .get(&action)
                    .map(|m| m.handler_block)
                    .unwrap_or(0);
                (block, addr_for_handle(&state, core, action))
            };
            let _ = run_guest_block(core, block, Some(action_addr));
        }
        E::DocumentPicked { picker, url } => {
            let (delegate, picker_addr, urls_addr) = {
                let mut state = cell.borrow_mut();
                let delegate = state
                    .uikit
                    .wave2
                    .doc_picker_ext
                    .get(&picker)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                let url_id = state.foundation.nsurl(&url);
                let urls_id = state.foundation.nsarray(&[url_id]);
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, picker.0 as u64),
                    state.addr_of(core, urls_id),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "documentPicker:didPickDocumentsAtURLs:", &[picker_addr, urls_addr], &[]);
        }
        E::DocumentPickerCancelled { picker } => {
            let (delegate, picker_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .doc_picker_ext
                    .get(&picker)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, picker.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "documentPickerWasCancelled:", &[picker_addr], &[]);
        }
        E::ImagePicked { picker } => {
            let (delegate, picker_addr, info_addr) = {
                let mut state = cell.borrow_mut();
                let (delegate, image) = state
                    .uikit
                    .wave2
                    .image_picker_ext
                    .get(&picker)
                    .map(|ext| (ext.delegate, ext.picked_image))
                    .unwrap_or_default();
                let image_result = uikit_object_result(&mut state, core, image, Some("UIImage"), "image", "UIImagePickerController");
                let image_addr = result_addr(core, &image_result);
                let image_id = state
                    .foundation_id_or_external(core, image_addr)
                    .unwrap_or_else(|| foundation_alloc(&mut state, "NSNull"));
                let key = state.foundation.nsstring("UIImagePickerControllerOriginalImage");
                let type_key = state.foundation.nsstring("UIImagePickerControllerMediaType");
                let type_value = state.foundation.nsstring("public.image");
                let info = state
                    .foundation
                    .nsdictionary(&[(key, image_id), (type_key, type_value)])
                    .unwrap_or_else(|_| foundation_alloc(&mut state, "NSDictionary"));
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, picker.0 as u64),
                    state.addr_of(core, info),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "imagePickerController:didFinishPickingMediaWithInfo:", &[picker_addr, info_addr], &[]);
        }
        E::ImagePickerCancelled { picker } => {
            let (delegate, picker_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .image_picker_ext
                    .get(&picker)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, picker.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "imagePickerControllerDidCancel:", &[picker_addr], &[]);
        }
        E::PopoverDismissed { popover } => {
            let (delegate, popover_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .popover_ext
                    .get(&popover)
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, popover.0 as u64),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "popoverPresentationControllerDidDismissPopover:", &[popover_addr], &[]);
        }
        E::ActivityFinished { controller, activity_type } => {
            let (block, type_addr, completed) = {
                let mut state = cell.borrow_mut();
                let aid = uikit::ActivityId(controller.0);
                let block = state
                    .uikit
                    .wave2
                    .activity_ext
                    .get(&aid)
                    .map(|ext| ext.completion_block)
                    .unwrap_or(0);
                let completed = state
                    .uikit
                    .activities
                    .get(&aid)
                    .and_then(|a| a.completed)
                    .unwrap_or(false);
                let type_addr = if activity_type.is_empty() {
                    0
                } else {
                    let id = state.foundation.nsstring(&activity_type);
                    state.addr_of(core, id)
                };
                (block, type_addr, completed)
            };
            if block != 0 {
                if let Ok(copied) = core.copy_block(block) {
                    let _ = core.call_guest_block(copied, &[type_addr, completed as u64, 0, 0], &[]);
                }
            }
        }
        E::SearchActiveChanged { controller, active } => {
            let (delegate, sc_addr) = {
                let state = cell.borrow();
                let delegate = state
                    .uikit
                    .wave2
                    .search_controller_ext
                    .get(&uikit::SearchControllerId(controller.0))
                    .map(|ext| ext.delegate)
                    .unwrap_or_default();
                (
                    objref_addr(&state, core, delegate),
                    addr_for_handle(&state, core, controller.0 as u64),
                )
            };
            let (will, did) = if active {
                ("willPresentSearchController:", "didPresentSearchController:")
            } else {
                ("willDismissSearchController:", "didDismissSearchController:")
            };
            let _ = guest_call_full(cell, core, delegate, will, &[sc_addr], &[]);
            let _ = guest_call_full(cell, core, delegate, did, &[sc_addr], &[]);
        }
        E::SearchTextChanged { bar } => {
            search_delegate_call(cell, core, bar, "searchBar:textDidChange:", true);
        }
        E::SearchButtonClicked { bar } => {
            search_delegate_call(cell, core, bar, "searchBarSearchButtonClicked:", false);
        }
        E::SearchCancelClicked { bar } => {
            search_delegate_call(cell, core, bar, "searchBarCancelButtonClicked:", false);
        }
        E::SearchScopeChanged { bar } => {
            search_delegate_call(cell, core, bar, "searchBar:selectedScopeButtonIndexDidChange:", true);
        }
        E::TextFieldDidBegin { view } => {
            text_delegate_call(cell, core, view, "textFieldDidBeginEditing:");
        }
        E::TextFieldDidEnd { view } => {
            text_delegate_call(cell, core, view, "textFieldDidEndEditing:");
        }
        E::TextFieldDidChange { view } => {
            text_delegate_call(cell, core, view, "textFieldDidChange:");
        }
        E::TextViewDidBegin { view } => {
            text_delegate_call(cell, core, view, "textViewDidBeginEditing:");
        }
        E::TextViewDidEnd { view } => {
            text_delegate_call(cell, core, view, "textViewDidEndEditing:");
        }
        E::TextViewDidChange { view } => {
            text_delegate_call(cell, core, view, "textViewDidChange:");
        }
        E::TraitChanged { view } => {
            let addr = view_addr(cell, core, view);
            let traits_addr = {
                let state = cell.borrow();
                addr_for_handle(&state, core, state.uikit.wave2.current_traits)
            };
            let _ = guest_call_full(cell, core, addr, "traitCollectionDidChange:", &[traits_addr], &[]);
        }
        E::TintChanged { view } => {
            let addr = view_addr(cell, core, view);
            let _ = guest_call_full(cell, core, addr, "tintColorDidChange", &[], &[]);
        }
        E::LayoutSubviews { view } => {
            let addr = view_addr(cell, core, view);
            if object_implements(cell, core, addr, "layoutSubviews") {
                let _ = guest_call_full(cell, core, addr, "layoutSubviews", &[], &[]);
            }
        }
        E::DidAddSubview { view, subview } => {
            let addr = view_addr(cell, core, view);
            let sub_addr = view_addr(cell, core, subview);
            let _ = guest_call_full(cell, core, addr, "didAddSubview:", &[sub_addr], &[]);
        }
        E::WillRemoveSubview { view, subview } => {
            let addr = view_addr(cell, core, view);
            let sub_addr = view_addr(cell, core, subview);
            let _ = guest_call_full(cell, core, addr, "willRemoveSubview:", &[sub_addr], &[]);
        }
        E::WillMoveToSuperview { view, superview } => {
            let addr = view_addr(cell, core, view);
            let super_addr = superview.map(|s| view_addr(cell, core, s)).unwrap_or(0);
            let _ = guest_call_full(cell, core, addr, "willMoveToSuperview:", &[super_addr], &[]);
        }
        E::DidMoveToSuperview { view } => {
            let addr = view_addr(cell, core, view);
            let _ = guest_call_full(cell, core, addr, "didMoveToSuperview", &[], &[]);
        }
        E::WillMoveToWindow { view, window } => {
            let addr = view_addr(cell, core, view);
            let window_addr = window.map(|w| view_addr(cell, core, w)).unwrap_or(0);
            let _ = guest_call_full(cell, core, addr, "willMoveToWindow:", &[window_addr], &[]);
        }
        E::DidMoveToWindow { view } => {
            let addr = view_addr(cell, core, view);
            let _ = guest_call_full(cell, core, addr, "didMoveToWindow", &[], &[]);
        }
        E::OrientationChanged { orientation } => {
            let (delegate, app_addr) = {
                let state = cell.borrow();
                (
                    state.app_delegate_addr,
                    core.object_addr_for("UIApplication", uikit::wave2::misc::APP_HANDLE),
                )
            };
            let _ = guest_call_full(cell, core, delegate, "application:didChangeStatusBarOrientation:", &[app_addr, orientation as u64], &[]);
        }
        E::DynamicColor { color, block } => {
            let traits_addr = {
                let state = cell.borrow();
                addr_for_handle(&state, core, state.uikit.wave2.current_traits)
            };
            if let Ok(result) = run_guest_block(core, block, Some(traits_addr)) {
                if result != 0 {
                    let resolved = {
                        let state = cell.borrow();
                        match core.lookup_object(result) {
                            Some((class, handle)) if class == "UIColor" => {
                                state.uikit.resolved_color(handle)
                            }
                            _ => None,
                        }
                    };
                    if let Some(resolved) = resolved {
                        cell.borrow_mut().uikit.colors.insert(color, resolved);
                    }
                }
            }
        }
        E::ReloadTable { view } => refresh_table_data_source(cell, core, view),
        E::ReloadCollection { view } => refresh_collection_data_source(cell, core, view),
        E::ReloadPicker { view } => refresh_picker_data_source(cell, core, view),
        E::GestureFired { gesture } => deliver_gesture_fired(cell, core, gesture),
        E::BarItemTapped { .. } => {}
    }
}

/// Deliver one fired gesture recognizer to guest code:
/// sync guest state from the fire snapshot, run the
/// delegate gates (shouldBegin, simultaneous recognition,
/// failure requirements), then deliver target-actions.
/// Host-created recognizers (no guest mirror) already
/// delivered through their Action events and skip here.
fn deliver_gesture_fired(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    gesture: uikit::GestureId,
) {
    let (addr, snap) = {
        let state = cell.borrow();
        let Some((addr, _)) = state
            .guest_gestures
            .iter()
            .find(|(_, h)| **h == gesture.0 as u64)
        else {
            return;
        };
        let addr = *addr;
        let Some(ext) = state.uikit.wave2.gesture_ext.get(&gesture) else {
            return;
        };
        let kind = state
            .uikit
            .gestures
            .get(&gesture)
            .map(|g| g.kind)
            .unwrap_or(uikit::GestureKind::Tap);
        let velocity = match kind {
            uikit::GestureKind::Pinch => (ext.fired_scale_velocity as f32, 0.0),
            uikit::GestureKind::Rotation => {
                (ext.fired_rotation_velocity as f32, 0.0)
            }
            _ => ext.fired_velocity,
        };
        (
            addr,
            (
                ext.fired_state,
                ext.fired_location,
                ext.fired_translation,
                velocity,
                ext.fired_scale,
                ext.fired_rotation,
                ext.fired_touch_count,
                ext.fail_requirements.clone(),
                kind,
            ),
        )
    };
    let (fired_state, location, translation, velocity, scale, rotation, touch_count, fail_reqs, kind) =
        snap;
    // Sync guest state before any handler reads it.
    let _ = guest_call_full(
        cell,
        core,
        addr,
        "gu_syncGestureState:locationX:locationY:translationX:translationY:velocityX:velocityY:scale:rotation:touchCount:",
        &[fired_state as u64, touch_count as u64],
        &[
            f64::from(location.0),
            f64::from(location.1),
            f64::from(translation.0),
            f64::from(translation.1),
            f64::from(velocity.0),
            f64::from(velocity.1),
            scale,
            rotation,
        ],
    );
    let has_delegate = cell.borrow().guest_gesture_delegates.contains_key(&addr);
    let begun = cell.borrow().gesture_begun.contains(&addr);
    // shouldBegin: asked at the first fire of a sequence
    // (began for continuous recognizers, recognized for
    // discrete ones).
    let discrete = matches!(kind, uikit::GestureKind::Tap | uikit::GestureKind::Swipe);
    let first_fire = fired_state == 1 || (discrete && fired_state == 3) || !begun;
    let delegate_addr = cell
        .borrow()
        .guest_gesture_delegates
        .get(&addr)
        .copied()
        .unwrap_or(0);
    if has_delegate && first_fire && fired_state != 4 && fired_state != 5 {
        let allowed = if object_implements(
            cell,
            core,
            delegate_addr,
            "gestureRecognizerShouldBegin:",
        ) {
            guest_call_full(
                cell,
                core,
                delegate_addr,
                "gestureRecognizerShouldBegin:",
                &[addr],
                &[],
            )
            .map(|r| matches!(r, MsgSendResult::Value(v) if v != 0))
            .unwrap_or(true)
        } else {
            true
        };
        if !allowed {
            let mut state = cell.borrow_mut();
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gesture) {
                ext.state = 0;
            }
            state.gesture_begun.retain(|a| *a != addr);
            return;
        }
    }
    // Failure requirements: a blocker that already
    // recognized this touch suppresses this recognizer.
    {
        let state = cell.borrow();
        let blocked = fail_reqs.iter().any(|other| {
            state
                .guest_gestures
                .iter()
                .find(|(_, h)| *h == other)
                .map(|(other_addr, _)| {
                    state.gesture_fired_this_touch.contains(other_addr)
                })
                .unwrap_or(false)
        });
        if blocked {
            return;
        }
    }
    // Simultaneous recognition: when another recognizer
    // already delivered this touch, this one needs the
    // delegate's yes (default no, as in UIKit).
    let others: Vec<u64> = {
        let state = cell.borrow();
        state
            .gesture_fired_this_touch
            .iter()
            .copied()
            .filter(|a| *a != addr)
            .collect()
    };
    if !others.is_empty() {
        let allowed = if has_delegate
            && object_implements(
                cell,
                core,
                delegate_addr,
                "gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:",
            ) {
            guest_call_full(
                cell,
                core,
                delegate_addr,
                "gestureRecognizer:shouldRecognizeSimultaneouslyWithGestureRecognizer:",
                &[addr, others[0]],
                &[],
            )
            .map(|r| matches!(r, MsgSendResult::Value(v) if v != 0))
            .unwrap_or(false)
        } else {
            false
        };
        if !allowed {
            return;
        }
    }
    let targets = {
        let state = cell.borrow();
        state
            .guest_gesture_targets
            .get(&addr)
            .cloned()
            .unwrap_or_default()
    };
    for (target, action) in &targets {
        if *target != 0 {
            deliver_action_to(cell, core, *target, action, addr);
        } else {
            // Nil target: walk the responder chain from
            // the recognizer's view.
            let view = {
                let state = cell.borrow();
                state
                    .uikit
                    .wave2
                    .gesture_ext
                    .get(&gesture)
                    .map(|ext| uikit::ViewId(ext.view_handle as u32))
            };
            if let Some(view) = view {
                deliver_action(cell, core, view, 0, action);
            }
        }
    }
    {
        let mut state = cell.borrow_mut();
        if !state.gesture_fired_this_touch.contains(&addr) {
            state.gesture_fired_this_touch.push(addr);
        }
        if matches!(fired_state, 1 | 2) {
            if !state.gesture_begun.contains(&addr) {
                state.gesture_begun.push(addr);
            }
        } else {
            state.gesture_begun.retain(|a| *a != addr);
        }
    }
}

fn scroll_delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
    selector: &str,
    extra_ints: &[u64],
    floats: &[f64],
) {
    let (delegate, view_addr) = {
        let state = cell.borrow();
        let delegate = state
            .uikit
            .wave2
            .scroll_ext
            .get(&view)
            .map(|ext| ext.delegate)
            .unwrap_or(0);
        let delegate_addr = raw_ref_addr(&state, core, delegate);
        (delegate_addr, addr_for_handle(&state, core, view.0 as u64))
    };
    let mut ints = vec![view_addr];
    ints.extend_from_slice(extra_ints);
    let _ = guest_call_full(cell, core, delegate, selector, &ints, floats);
}

fn table_delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
    selector: &str,
    section: usize,
    row: usize,
    selection: bool,
) {
    let (delegate, table_addr, ip_addr, cell_addr) = {
        let mut state = cell.borrow_mut();
        let delegate = state
            .uikit
            .wave2
            .table_ext
            .get(&view)
            .map(|ext| ext.delegate)
            .unwrap_or(0);
        let delegate_addr = raw_ref_addr(&state, core, delegate);
        let ip_id = foundation_indexpath(&mut state, section as i64, row as i64);
        let cell_addr = state
            .uikit
            .wave2
            .table_ext
            .get(&view)
            .and_then(|t| t.cells.get(&(section, row)))
            .map(|c| addr_for_handle(&state, core, c.view.0 as u64))
            .unwrap_or(0);
        (
            delegate_addr,
            addr_for_handle(&state, core, view.0 as u64),
            state.addr_of(core, ip_id),
            cell_addr,
        )
    };
    let ints: Vec<u64> = if selection {
        vec![table_addr, ip_addr]
    } else {
        vec![table_addr, cell_addr, ip_addr]
    };
    let _ = guest_call_full(cell, core, delegate, selector, &ints, &[]);
}

fn collection_delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
    selector: &str,
    section: usize,
    item: usize,
    selection: bool,
) {
    let (delegate, collection_addr, ip_addr, cell_addr) = {
        let mut state = cell.borrow_mut();
        let delegate = state
            .uikit
            .wave2
            .collection_ext
            .get(&view)
            .map(|ext| ext.delegate)
            .unwrap_or(0);
        let delegate_addr = raw_ref_addr(&state, core, delegate);
        let ip_id = foundation_indexpath(&mut state, section as i64, item as i64);
        let cell_addr = state
            .uikit
            .wave2
            .collection_ext
            .get(&view)
            .and_then(|c| c.cells.get(&(section, item)))
            .map(|c| addr_for_handle(&state, core, c.view.0 as u64))
            .unwrap_or(0);
        (
            delegate_addr,
            addr_for_handle(&state, core, view.0 as u64),
            state.addr_of(core, ip_id),
            cell_addr,
        )
    };
    let ints: Vec<u64> = if selection {
        vec![collection_addr, ip_addr]
    } else {
        vec![collection_addr, cell_addr, ip_addr]
    };
    let _ = guest_call_full(cell, core, delegate, selector, &ints, &[]);
}

fn search_delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    bar: uikit::ViewId,
    selector: &str,
    with_value: bool,
) {
    let (delegate, bar_addr, value_addr) = {
        let mut state = cell.borrow_mut();
        let delegate = state
            .uikit
            .wave2
            .search_bar_ext
            .get(&bar)
            .map(|ext| ext.delegate)
            .unwrap_or(0);
        let delegate_addr = raw_ref_addr(&state, core, delegate);
        let value_addr = if selector == "searchBar:textDidChange:" {
            let text = state
                .uikit
                .search_bars
                .get(&bar)
                .map(|b| b.text.clone())
                .unwrap_or_default();
            let id = state.foundation.nsstring(&text);
            state.addr_of(core, id)
        } else if selector == "searchBar:selectedScopeButtonIndexDidChange:" {
            state
                .uikit
                .wave2
                .search_bar_ext
                .get(&bar)
                .map(|ext| ext.selected_scope as u64)
                .unwrap_or(0)
        } else {
            0
        };
        (
            delegate_addr,
            addr_for_handle(&state, core, bar.0 as u64),
            value_addr,
        )
    };
    let ints: Vec<u64> = if with_value {
        vec![bar_addr, value_addr]
    } else {
        vec![bar_addr]
    };
    let _ = guest_call_full(cell, core, delegate, selector, &ints, &[]);
}

fn text_delegate_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
    selector: &str,
) {
    let (delegate, view_addr) = {
        let state = cell.borrow();
        let delegate = state
            .uikit
            .wave2
            .text_field_ext
            .get(&view)
            .map(|ext| ext.delegate)
            .or_else(|| {
                state
                    .uikit
                    .wave2
                    .text_view_ext
                    .get(&view)
                    .map(|ext| ext.delegate)
            })
            .unwrap_or(0);
        let delegate_addr = raw_ref_addr(&state, core, delegate);
        (delegate_addr, addr_for_handle(&state, core, view.0 as u64))
    };
    let _ = guest_call_full(cell, core, delegate, selector, &[view_addr], &[]);
}

/// An index-path guest address for data-source calls.
fn indexpath_addr(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    section: usize,
    row: usize,
) -> u64 {
    let mut state = cell.borrow_mut();
    let id = foundation_indexpath(&mut state, section as i64, row as i64);
    state.addr_of(core, id)
}

/// An integer result from a guest call (0 when the method
/// is absent or returns nothing).
fn guest_int_result(result: &Result<MsgSendResult, BridgeError>) -> Option<i64> {
    match result {
        Ok(MsgSendResult::Value(value)) => Some(*value as i64),
        Ok(MsgSendResult::Double(value)) => Some(*value as i64),
        _ => None,
    }
}

/// Re-query a table's data source in guest code: counts,
/// titles, heights, then a cell per row (guest cells keep
/// their guest identity).
fn refresh_table_data_source(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId) {
    let (ds_addr, table_addr) = {
        let state = cell.borrow();
        let ds = state
            .uikit
            .wave2
            .table_ext
            .get(&view)
            .map(|ext| ext.data_source)
            .unwrap_or(0);
        let ds_addr = raw_ref_addr(&state, core, ds);
        (ds_addr, addr_for_handle(&state, core, view.0 as u64))
    };
    if ds_addr == 0 {
        return;
    }
    let sections = guest_int_result(&guest_call_full(
        cell,
        core,
        ds_addr,
        "numberOfSectionsInTableView:",
        &[table_addr],
        &[],
    ))
    .unwrap_or(1)
    .clamp(0, 1000) as usize;
    let mut counts = Vec::new();
    let mut header_titles: Vec<Option<String>> = Vec::new();
    let mut footer_titles: Vec<Option<String>> = Vec::new();
    let mut header_heights: Vec<(usize, f32)> = Vec::new();
    let mut footer_heights: Vec<(usize, f32)> = Vec::new();
    for section in 0..sections {
        let rows = guest_int_result(&guest_call_full(
            cell,
            core,
            ds_addr,
            "tableView:numberOfRowsInSection:",
            &[table_addr, section as u64],
            &[],
        ))
        .unwrap_or(0)
        .clamp(0, 100_000) as usize;
        counts.push(rows);
        let header = guest_call_full(
            cell,
            core,
            ds_addr,
            "tableView:titleForHeaderInSection:",
            &[table_addr, section as u64],
            &[],
        )
        .ok()
        .map(|result| result_addr(core, &result))
        .and_then(|addr| {
            let mut state = cell.borrow_mut();
            state.nsstring_value_of(core, addr)
        });
        header_titles.push(header);
        let footer = guest_call_full(
            cell,
            core,
            ds_addr,
            "tableView:titleForFooterInSection:",
            &[table_addr, section as u64],
            &[],
        )
        .ok()
        .map(|result| result_addr(core, &result))
        .and_then(|addr| {
            let mut state = cell.borrow_mut();
            state.nsstring_value_of(core, addr)
        });
        footer_titles.push(footer);
        if object_implements(cell, core, ds_addr, "tableView:heightForHeaderInSection:") {
            if let Ok(MsgSendResult::Double(height)) = guest_call_full(
                cell,
                core,
                ds_addr,
                "tableView:heightForHeaderInSection:",
                &[table_addr, section as u64],
                &[],
            ) {
                header_heights.push((section, height as f32));
            }
        }
        if object_implements(cell, core, ds_addr, "tableView:heightForFooterInSection:") {
            if let Ok(MsgSendResult::Double(height)) = guest_call_full(
                cell,
                core,
                ds_addr,
                "tableView:heightForFooterInSection:",
                &[table_addr, section as u64],
                &[],
            ) {
                footer_heights.push((section, height as f32));
            }
        }
    }
    {
        let mut state = cell.borrow_mut();
        if let Some(te) = state.uikit.wave2.table_ext.get_mut(&view) {
            te.counts = counts.clone();
            for (section, height) in &header_heights {
                te.header_heights.insert(*section, *height);
            }
            for (section, height) in &footer_heights {
                te.footer_heights.insert(*section, *height);
            }
        }
        if let Some(table) = state.uikit.tables.get_mut(&view) {
            table.sections = counts
                .iter()
                .map(|rows| vec![String::new(); *rows])
                .collect();
            table.header_titles = header_titles.clone();
            table.footer_titles = footer_titles.clone();
        }
    }
    if object_implements(cell, core, ds_addr, "tableView:heightForRowAtIndexPath:") {
        for (section, rows) in counts.iter().enumerate() {
            for row in 0..*rows {
                let ip = indexpath_addr(cell, core, section, row);
                if let Ok(MsgSendResult::Double(height)) = guest_call_full(
                    cell,
                    core,
                    ds_addr,
                    "tableView:heightForRowAtIndexPath:",
                    &[table_addr, ip],
                    &[],
                ) {
                    let mut state = cell.borrow_mut();
                    if let Some(te) = state.uikit.wave2.table_ext.get_mut(&view) {
                        te.row_heights.insert((section, row), height as f32);
                    }
                }
            }
        }
    }
    for (section, rows) in counts.iter().enumerate() {
        for row in 0..*rows {
            let ip = indexpath_addr(cell, core, section, row);
            let result = guest_call_full(
                cell,
                core,
                ds_addr,
                "tableView:cellForRowAtIndexPath:",
                &[table_addr, ip],
                &[],
            );
            let Ok(result) = result else { continue };
            let cell_addr = result_addr(core, &result);
            if cell_addr == 0 {
                continue;
            }
            let mut state = cell.borrow_mut();
            let cell_handle = if let Some((_, handle)) = core.lookup_object(cell_addr) {
                handle
            } else {
                guest_view_handle(&mut state, core, cell_addr)
            };
            if cell_handle == 0 {
                continue;
            }
            let cell_view = uikit::ViewId(cell_handle as u32);
            if let Some(ext) = state.uikit.wave2.cell_ext.get_mut(&cell_view) {
                ext.index_path = Some((section, row));
                if core.lookup_object(cell_addr).is_none() {
                    ext.guest_addr = cell_addr;
                }
            }
            if let Some(te) = state.uikit.wave2.table_ext.get_mut(&view) {
                te.cells.insert(
                    (section, row),
                    uikit::wave2::CellRef {
                        view: cell_view,
                        guest_addr: cell_addr,
                    },
                );
            }
            let _ = state.uikit.insert_subview(view, cell_view, i64::MAX);
            state.uikit.wave2.queue(uikit::wave2::Wave2Event::TableWillDisplayCell {
                view,
                section,
                row,
            });
        }
    }
    {
        let mut state = cell.borrow_mut();
        uikit::wave2::controls::materialize_table_cells(&mut state.uikit, view);
    }
}

/// Re-query a collection's data source in guest code.
fn refresh_collection_data_source(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    view: uikit::ViewId,
) {
    let (ds_addr, collection_addr, layout_addr) = {
        let state = cell.borrow();
        let ds = state
            .uikit
            .wave2
            .collection_ext
            .get(&view)
            .map(|ext| ext.data_source)
            .unwrap_or(0);
        let ds_addr = raw_ref_addr(&state, core, ds);
        let layout = state
            .uikit
            .wave2
            .collection_ext
            .get(&view)
            .and_then(|ext| ext.layout)
            .unwrap_or(0);
        (
            ds_addr,
            addr_for_handle(&state, core, view.0 as u64),
            addr_for_handle(&state, core, layout),
        )
    };
    if ds_addr == 0 {
        return;
    }
    let sections = guest_int_result(&guest_call_full(
        cell,
        core,
        ds_addr,
        "numberOfSectionsInCollectionView:",
        &[collection_addr],
        &[],
    ))
    .unwrap_or(1)
    .clamp(0, 1000) as usize;
    let mut counts = Vec::new();
    for section in 0..sections {
        let items = guest_int_result(&guest_call_full(
            cell,
            core,
            ds_addr,
            "collectionView:numberOfItemsInSection:",
            &[collection_addr, section as u64],
            &[],
        ))
        .unwrap_or(0)
        .clamp(0, 100_000) as usize;
        counts.push(items);
    }
    {
        let mut state = cell.borrow_mut();
        if let Some(ce) = state.uikit.wave2.collection_ext.get_mut(&view) {
            ce.counts = counts.clone();
        }
        if let Some(collection) = state.uikit.collections.get_mut(&view) {
            collection.sections = counts
                .iter()
                .map(|items| vec![String::new(); *items])
                .collect();
        }
    }
    if object_implements(cell, core, ds_addr, "collectionView:layout:sizeForItemAtIndexPath:") {
        for (section, items) in counts.iter().enumerate() {
            for item in 0..*items {
                let ip = indexpath_addr(cell, core, section, item);
                if let Ok(MsgSendResult::Size(w, h)) = guest_call_full(
                    cell,
                    core,
                    ds_addr,
                    "collectionView:layout:sizeForItemAtIndexPath:",
                    &[collection_addr, layout_addr, ip],
                    &[],
                ) {
                    let mut state = cell.borrow_mut();
                    if let Some(ce) = state.uikit.wave2.collection_ext.get_mut(&view) {
                        ce.item_sizes
                            .insert((section, item), coregraphics::CGSize::new(w as f32, h as f32));
                    }
                }
            }
        }
    }
    for (section, items) in counts.iter().enumerate() {
        for item in 0..*items {
            let ip = indexpath_addr(cell, core, section, item);
            let result = guest_call_full(
                cell,
                core,
                ds_addr,
                "collectionView:cellForItemAtIndexPath:",
                &[collection_addr, ip],
                &[],
            );
            let Ok(result) = result else { continue };
            let cell_addr = result_addr(core, &result);
            if cell_addr == 0 {
                continue;
            }
            let mut state = cell.borrow_mut();
            let cell_handle = if let Some((_, handle)) = core.lookup_object(cell_addr) {
                handle
            } else {
                guest_view_handle(&mut state, core, cell_addr)
            };
            if cell_handle == 0 {
                continue;
            }
            let cell_view = uikit::ViewId(cell_handle as u32);
            if let Some(ext) = state.uikit.wave2.cell_ext.get_mut(&cell_view) {
                ext.index_path = Some((section, item));
                if core.lookup_object(cell_addr).is_none() {
                    ext.guest_addr = cell_addr;
                }
            }
            if let Some(ce) = state.uikit.wave2.collection_ext.get_mut(&view) {
                ce.cells.insert(
                    (section, item),
                    uikit::wave2::CellRef {
                        view: cell_view,
                        guest_addr: cell_addr,
                    },
                );
            }
            let _ = state.uikit.insert_subview(view, cell_view, i64::MAX);
            state
                .uikit
                .wave2
                .queue(uikit::wave2::Wave2Event::CollectionWillDisplayCell {
                    view,
                    section,
                    item,
                });
        }
        // Supplementary views (section headers and footers).
        if object_implements(
            cell,
            core,
            ds_addr,
            "collectionView:viewForSupplementaryElementOfKind:atIndexPath:",
        ) {
            for kind in [
                "UICollectionElementKindSectionHeader",
                "UICollectionElementKindSectionFooter",
            ] {
                let ip = indexpath_addr(cell, core, section, 0);
                let kind_addr = {
                    let mut state = cell.borrow_mut();
                    let id = state.foundation.nsstring(kind);
                    state.addr_of(core, id)
                };
                let result = guest_call_full(
                    cell,
                    core,
                    ds_addr,
                    "collectionView:viewForSupplementaryElementOfKind:atIndexPath:",
                    &[collection_addr, kind_addr, ip],
                    &[],
                );
                let Ok(result) = result else { continue };
                let supp_addr = result_addr(core, &result);
                if supp_addr == 0 {
                    continue;
                }
                let mut state = cell.borrow_mut();
                let supp_handle = if let Some((_, handle)) = core.lookup_object(supp_addr) {
                    handle
                } else {
                    guest_view_handle(&mut state, core, supp_addr)
                };
                if supp_handle == 0 {
                    continue;
                }
                let supp_view = uikit::ViewId(supp_handle as u32);
                if let Some(ce) = state.uikit.wave2.collection_ext.get_mut(&view) {
                    ce.supplementary.insert(
                        (kind.to_string(), section, 0),
                        uikit::wave2::CellRef {
                            view: supp_view,
                            guest_addr: supp_addr,
                        },
                    );
                }
                let _ = state.uikit.insert_subview(view, supp_view, i64::MAX);
            }
        }
    }
    {
        let mut state = cell.borrow_mut();
        uikit::wave2::controls::materialize_collection_cells(&mut state.uikit, view);
    }
}

/// Re-query a picker's data source in guest code.
fn refresh_picker_data_source(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore, view: uikit::ViewId) {
    let (ds_addr, picker_addr) = {
        let state = cell.borrow();
        let ds = state
            .uikit
            .wave2
            .picker_ext
            .get(&view)
            .map(|ext| ext.data_source)
            .unwrap_or(0);
        let ds_addr = raw_ref_addr(&state, core, ds);
        (ds_addr, addr_for_handle(&state, core, view.0 as u64))
    };
    if ds_addr == 0 {
        return;
    }
    let components = guest_int_result(&guest_call_full(
        cell,
        core,
        ds_addr,
        "numberOfComponentsInPickerView:",
        &[picker_addr],
        &[],
    ))
    .unwrap_or(1)
    .clamp(0, 64) as usize;
    let mut counts = Vec::new();
    let mut titles: Vec<Vec<String>> = Vec::new();
    for component in 0..components {
        let rows = guest_int_result(&guest_call_full(
            cell,
            core,
            ds_addr,
            "pickerView:numberOfRowsInComponent:",
            &[picker_addr, component as u64],
            &[],
        ))
        .unwrap_or(0)
        .clamp(0, 100_000) as usize;
        counts.push(rows);
        let mut component_titles = Vec::new();
        for row in 0..rows {
            let title = guest_call_full(
                cell,
                core,
                ds_addr,
                "pickerView:titleForRow:forComponent:",
                &[picker_addr, row as u64, component as u64],
                &[],
            )
            .ok()
            .map(|result| result_addr(core, &result))
            .and_then(|addr| {
                let mut state = cell.borrow_mut();
                state.nsstring_value_of(core, addr)
            })
            .unwrap_or_default();
            component_titles.push(title);
        }
        titles.push(component_titles);
    }
    let mut state = cell.borrow_mut();
    if let Some(ext) = state.uikit.wave2.picker_ext.get_mut(&view) {
        ext.component_counts = counts.clone();
        ext.titles = titles.clone();
        ext.selected = counts
            .iter()
            .enumerate()
            .map(|(index, count)| {
                let current = ext.selected.get(index).copied().unwrap_or(0);
                if *count == 0 {
                    0
                } else {
                    current.clamp(0, *count as i64 - 1)
                }
            })
            .collect();
    }
    if let Some(picker) = state.uikit.pickers.get_mut(&view) {
        picker.components = titles;
        picker.selected_rows = counts.iter().map(|_| 0).collect();
    }
}

/// Deliver every TouchUpInside action in `fired`; returns
/// whether at least one reached a handler.
#[cfg(test)]
fn deliver_fired_actions(
    state: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    fired: &[uikit::FiredAction],
) -> Result<bool, String> {
    let mut delivered = false;
    for action in fired {
        if deliver_action(state, core, action.button, action.target, &action.action)
            && action.events & TOUCH_UP_INSIDE != 0
        {
            delivered = true;
        }
    }
    Ok(delivered)
}

/// View-tree facts for verification: how many buttons the
/// guest UI built, the label texts, and the subview count.
#[derive(Debug, Clone)]
pub struct UiStats {
    pub buttons: usize,
    pub label_texts: Vec<String>,
    pub subviews: usize,
}

/// UIControlEventTouchUpInside.
const TOUCH_UP_INSIDE: u64 = 1 << 6;

/// Deliver one lifecycle step to guest code: move
/// applicationState the way UIKit does around the
/// callback (resign runs while still Active, background
/// is set before its callback, foreground runs while
/// still Background, active is set before its callback),
/// call the app-delegate selector when the guest
/// implements it, then post the UIApplication
/// notification and drain it to observers.
fn bridge_lifecycle_event(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    event: crate::lifecycle::LifecycleEvent,
) {
    use crate::lifecycle::LifecycleEvent;
    match event {
        LifecycleEvent::DidEnterBackground => {
            cell.borrow_mut().app.state = ApplicationState::Background;
        }
        LifecycleEvent::DidBecomeActive => {
            cell.borrow_mut().app.state = ApplicationState::Active;
        }
        LifecycleEvent::WillResignActive | LifecycleEvent::WillEnterForeground => {}
    }
    let (delegate, app_addr) = {
        let state = cell.borrow();
        let app_addr = if state.app_object_addr != 0 {
            state.app_object_addr
        } else {
            core.object_addr_for("UIApplication", uikit::wave2::misc::APP_HANDLE)
        };
        (state.app_delegate_addr, app_addr)
    };
    if delegate != 0 {
        if let Some(class) = core.class_name(delegate).map(|s| s.to_string()) {
            let _ = call_delegate_method(
                core,
                &class,
                delegate,
                event.delegate_selector(),
                &[app_addr],
            );
        }
    }
    {
        let mut state = cell.borrow_mut();
        let object = if app_addr != 0 {
            Some(state.foundation.external_object(app_addr, "UIApplication"))
        } else {
            None
        };
        state
            .foundation
            .post_default_notification(event.notification_name(), object);
    }
    drain_foundation_pending(cell, core);
    match event {
        LifecycleEvent::WillResignActive | LifecycleEvent::WillEnterForeground => {
            cell.borrow_mut().app.state = ApplicationState::Inactive;
        }
        LifecycleEvent::DidEnterBackground | LifecycleEvent::DidBecomeActive => {}
    }
}

/// The navigation controller an edge-back should pop: the
/// deepest visible stack. A candidate's top controller
/// must be in the key window's view hierarchy with no
/// modal presented above it. Deterministic on ties
/// (deepest stack, then lowest id).
fn edge_back_target(state: &HleState, window_handle: u64) -> Option<uikit::NavigationControllerId> {
    let window = uikit::WindowId(window_handle as u32);
    let root = state.uikit.root_view(window).ok()?;
    let mut in_hierarchy: Vec<uikit::ViewId> = Vec::new();
    let mut stack = vec![root];
    while let Some(view) = stack.pop() {
        in_hierarchy.push(view);
        if let Ok(v) = state.uikit.view(view) {
            stack.extend(v.subviews.iter().copied());
        }
    }
    let mut best: Option<(usize, u32)> = None;
    for nav in state.uikit.nav_controllers.values() {
        if nav.depth() <= 1 {
            continue;
        }
        let Some(top) = nav.top() else { continue };
        let Some(top_view) = state.uikit.controllers.get(&top).and_then(|c| c.view) else {
            continue;
        };
        if !in_hierarchy.contains(&top_view) {
            continue;
        }
        if state.uikit.controller_ext(top).presented.is_some() {
            continue;
        }
        let candidate = (nav.depth(), nav.id.0);
        let better = match best {
            None => true,
            Some((depth, id)) => candidate.0 > depth || (candidate.0 == depth && candidate.1 < id),
        };
        if better {
            best = Some(candidate);
        }
    }
    best.map(|(_, id)| uikit::NavigationControllerId(id))
}

/// Deliver a completed left-edge back. Guest-backed nav
/// controllers pop through their guest IMP so the guest
/// stack stays authoritative (the nav-bar back tap does
/// the same); host-only stacks pop through the host
/// navigation surface. Either way the pending UIKit
/// lifecycle drains to guest code. Returns whether a
/// controller popped. Mid-gesture progress is not
/// forwarded: no guest interactive-transition surface
/// exists yet, so the completed gesture delivers the pop
/// it would complete.
fn bridge_edge_back(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    window_handle: u64,
) -> bool {
    let Some(nav) = edge_back_target(&cell.borrow(), window_handle) else {
        return false;
    };
    let guest_addr = {
        let state = cell.borrow();
        guest_controller_addr(&state, nav.0 as u64)
    };
    let popped = if let Some(addr) = guest_addr {
        let depth_before = cell
            .borrow()
            .uikit
            .nav_controllers
            .get(&nav)
            .map(|n| n.depth())
            .unwrap_or(0);
        let _ = guest_call_full(cell, core, addr, "popViewControllerAnimated:", &[1], &[]);
        cell.borrow()
            .uikit
            .nav_controllers
            .get(&nav)
            .map(|n| n.depth())
            .unwrap_or(0)
            < depth_before
    } else {
        let mut state = cell.borrow_mut();
        uikit::wave2::containers::nav_pop(&mut state.uikit, nav, true).is_some()
    };
    if popped {
        drain_uikit_pending(cell, core);
    }
    popped
}

/// A launched real app, kept alive for rendering and touch.
pub struct RealAppSession {
    bridge: DirectBridge,
    state: Rc<RefCell<HleState>>,
    /// Guest data-dir lock, held for the session's
    /// lifetime and released when the session drops.
    _data_lock: crate::lifeline::DataDirLock,
    _stack: RealMapping,
    _image: macho_loader::RealImage,
    /// Materialized shipped images; kept so their mappings
    /// outlive the session.
    _shipped_images: Vec<macho_loader::RealImage>,
    window_handle: u64,
    window_is_guest: bool,
    /// Presses whose target/action reached a handler. Only
    /// real deliveries count; a hit-test press with no
    /// deliverable action does not.
    guest_presses: u64,
    report: RealLaunchReport,
    /// Wall microseconds of the first successful
    /// `render_frame` call; 0 until a frame renders.
    first_frame_us: u64,
    /// Frames rendered through `render_frame`.
    frames_rendered: u64,
    /// Total wall microseconds across `render_frame` calls.
    frame_total_us: u64,
    /// Dispatches executed inside `render_frame` calls
    /// (display-link ticks, draw delivery, layout): the
    /// per-frame dispatch cost.
    frame_dispatches: u64,
    /// Retained frame + canvas for damage-aware presents.
    present_canvas: crate::damage_present::PresentCanvas,
}

impl RealAppSession {
    pub fn report(&self) -> &RealLaunchReport {
        &self.report
    }

    /// The guest app made its own window key and visible with
    /// a guest root view controller.
    pub fn window_is_guest(&self) -> bool {
        self.window_is_guest
    }

    /// The guest window's root-view size in points.
    pub fn window_size(&self) -> (f32, f32) {
        let state = self.state.borrow();
        if self.window_handle == 0 {
            return (0.0, 0.0);
        }
        match state.uikit.root_view(uikit::WindowId(self.window_handle as u32)) {
            Ok(root) => match state.uikit.view(root) {
                Ok(view) => (view.frame.width(), view.frame.height()),
                Err(_) => (0.0, 0.0),
            },
            Err(_) => (0.0, 0.0),
        }
    }

    /// Render the guest window into a width-by-height RGBA
    /// frame, letterboxed on black at the window's aspect.
    /// Wall microseconds of the first successful frame
    /// render; 0 until a frame renders.
    pub fn first_frame_us(&self) -> u64 {
        self.first_frame_us
    }

    /// Frame cost stats: (frames, total frame microseconds,
    /// dispatches executed inside frame renders).
    pub fn frame_stats(&self) -> (u64, u64, u64) {
        (
            self.frames_rendered,
            self.frame_total_us,
            self.frame_dispatches,
        )
    }

    /// Damage-present statistics: presents, full presents,
    /// bytes copied, bytes a full copy would have moved,
    /// damage rects blitted.
    pub fn present_stats(&self) -> crate::damage_present::PresentStats {
        self.present_canvas.stats()
    }

    /// Records the present with the pacer: the fire time
    /// is taken before display links tick (link callbacks
    /// post commits this frame presents), and the present
    /// consumes the newest pending commit.
    pub fn render_frame(&mut self, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
        let frame_start = std::time::Instant::now();
        let frame_calls_before = self.bridge.core.calls;
        if self.window_handle == 0 || width == 0 || height == 0 {
            return None;
        }
        let (win_w, win_h) = self.window_size();
        if win_w <= 0.0 || win_h <= 0.0 {
            return None;
        }
        let scale = (width as f32 / win_w).min(height as f32 / win_h);
        let render_w = ((win_w * scale).round() as u32).clamp(1, width);
        let render_h = ((win_h * scale).round() as u32).clamp(1, height);
        let fire_ns = self.state.borrow().now_ns();
        let _guard = self.bridge.activate();
        crate::guest_quartzcore::tick_display_links(&self.state, &mut self.bridge.core);
        crate::guest_media::tick_players(&self.state, &mut self.bridge.core);
        prepare_guest_draw(&self.state, &mut self.bridge.core, self.window_handle);
        drain_uikit_pending(&self.state, &mut self.bridge.core);
        let frame = {
            let state = self.state.borrow();
            state
                .uikit
                .render_window_to_rgba(
                    uikit::WindowId(self.window_handle as u32),
                    render_w as usize,
                    render_h as usize,
                )
                .ok()?
        };
        let offset_x = (width - render_w) / 2;
        let offset_y = (height - render_h) / 2;
        let canvas = if damage_present_enabled() {
            // Drain guest-mutation damage noted since the
            // last present; convert points to frame pixels.
            let (noted_pts, noted_full) = {
                let mut state = self.state.borrow_mut();
                let rects = std::mem::take(&mut state.present_damage_rects);
                let full = std::mem::take(&mut state.present_damage_full);
                (rects, full)
            };
            let sx = render_w as f32 / win_w;
            let sy = render_h as f32 / win_h;
            let noted: Vec<crate::damage_present::DamageRect> = noted_pts
                .iter()
                .filter_map(|&(x, y, w, h)| {
                    let px = (x * sx).floor().max(0.0) as u32;
                    let py = (y * sy).floor().max(0.0) as u32;
                    let pw = ((x + w) * sx).ceil().max(0.0) as u32;
                    let ph = ((y + h) * sy).ceil().max(0.0) as u32;
                    (pw > px && ph > py).then_some(crate::damage_present::DamageRect {
                        x: px,
                        y: py,
                        w: pw - px,
                        h: ph - py,
                    })
                })
                .collect();
            self.present_canvas.present(
                &frame.rgba,
                render_w,
                render_h,
                width,
                height,
                offset_x,
                offset_y,
                &noted,
                noted_full,
            )
        } else {
            crate::damage_present::present_full_copy(
                &frame.rgba,
                render_w,
                render_h,
                width,
                height,
                offset_x,
                offset_y,
            )
        };
        let frame_us = frame_start.elapsed().as_micros() as u64;
        let frame_calls = self.bridge.core.calls - frame_calls_before;
        self.frames_rendered += 1;
        self.frame_total_us += frame_us;
        self.frame_dispatches += frame_calls;
        if self.first_frame_us == 0 {
            self.first_frame_us = frame_us;
        }
        if timing_enabled() {
            eprintln!(
                "TIMING frame={} frame_us={} frame_dispatches={}",
                self.frames_rendered, frame_us, frame_calls
            );
        }
        {
            let mut state = self.state.borrow_mut();
            let done_ns = state.now_ns();
            state.pacer.begin_present(fire_ns, done_ns);
        }
        Some((width, height, canvas))
    }

    /// Present only when the pacer fires: a commit is due
    /// under the commit-vsync rule (or a grid tick is due
    /// for active display links). Returns the frame when
    /// one presented, `None` when the presenter should
    /// wait. This is the launcher's frame-loop entry: it
    /// polls at vsync and after each touch, and the pacer
    /// decides, so renders start at commit time instead
    /// of at the next timer tick.
    pub fn present_if_due(&mut self, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
        let due = {
            let state = self.state.borrow();
            let links_active = state.display_links.values().any(|paused| !paused);
            state.pacer.decide(state.now_ns(), links_active)
                == crate::frame_pacer::Decision::FireNow
        };
        if due {
            self.render_frame(width, height)
        } else {
            None
        }
    }

    /// Select the pacing mode (comparison flag; the env
    /// `IOS_RUNTIME_COMMIT_VSYNC=0` selects legacy).
    pub fn set_pacer_mode(&mut self, mode: crate::frame_pacer::PacerMode) {
        self.state.borrow_mut().pacer.set_mode(mode);
    }

    /// Pacer counters for probes and diagnostics:
    /// (mode, commits posted, commits presented, commits
    /// coalesced away, median commit-to-present ns,
    /// p95 commit-to-present ns).
    pub fn pacer_stats(
        &self,
    ) -> (
        crate::frame_pacer::PacerMode,
        u64,
        u64,
        u64,
        Option<u64>,
        Option<u64>,
    ) {
        let state = self.state.borrow();
        (
            state.pacer.mode(),
            state.pacer.commit_seq(),
            state.pacer.presented_count(),
            state.pacer.dropped(),
            state.pacer.median_commit_latency_ns(),
            state.pacer.p95_commit_latency_ns(),
        )
    }

    /// Vsync fire times recorded by the pacer.
    pub fn pacer_fires_ns(&self) -> Vec<u64> {
        self.state.borrow().pacer.fires_ns()
    }

    /// Sequence of the newest commit the pacer has
    /// presented (the drain target for probes: coalesced
    /// commits never present, so counts do not converge).
    pub fn pacer_presented_seq(&self) -> u64 {
        self.state.borrow().pacer.presented_seq()
    }

    /// Render the guest window to a PNG at its native aspect.
    pub fn render_png(&mut self, width: u32, height: u32, path: &str) -> Result<(), String> {
        let _guard = self.bridge.activate();
        crate::guest_quartzcore::tick_display_links(&self.state, &mut self.bridge.core);
        crate::guest_media::tick_players(&self.state, &mut self.bridge.core);
        prepare_guest_draw(&self.state, &mut self.bridge.core, self.window_handle);
        drain_uikit_pending(&self.state, &mut self.bridge.core);
        let state = self.state.borrow();
        state
            .uikit
            .render_window_to_png(
                uikit::WindowId(self.window_handle as u32),
                width as usize,
                height as usize,
                std::path::Path::new(path),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Inject one touch in 200-point square coordinates (the
    /// launcher's frame space); the letterbox mapping converts
    /// to window points. Returns whether the press reached a
    /// target/action handler.
    pub fn touch_square(
        &mut self,
        phase: crate::touch::TouchPhase,
        x: f32,
        y: f32,
    ) -> Result<bool, String> {
        let (win_w, win_h) = self.window_size();
        if win_w <= 0.0 || win_h <= 0.0 {
            return Err("no guest window".to_string());
        }
        let scale = (200.0 / win_w).min(200.0 / win_h);
        let offset_x = (200.0 - win_w * scale) / 2.0;
        let offset_y = (200.0 - win_h * scale) / 2.0;
        let gx = (x - offset_x) / scale;
        let gy = (y - offset_y) / scale;
        self.touch_window(phase, gx, gy)
    }

    /// Inject one touch in window points. A completed press
    /// delivers each TouchUpInside target/action to its
    /// handler through dispatch, so a guest target runs its
    /// guest IMP with the button as sender. Returns whether
    /// at least one delivery reached a handler; only then
    /// does the press count.
    pub fn touch_window(
        &mut self,
        phase: crate::touch::TouchPhase,
        x: f32,
        y: f32,
    ) -> Result<bool, String> {
        if self.window_handle == 0 {
            return Err("no guest window".to_string());
        }
        let _guard = self.bridge.activate();
        // Touch origin for touch-to-frame accounting: the
        // delivery instant (the bridge carries no event
        // timestamp). Posted as a commit after delivery so
        // the presenter fires on touch, drags included.
        // No predicted touches: the guest measures fling
        // velocity from real positions at lift.
        let touch_ns = self.state.borrow().now_ns();
        let presses = bridge_touch(
            &self.state,
            &mut self.bridge.core,
            self.window_handle,
            phase,
            x,
            y,
        )
        .map_err(|e| e.to_string())?;
        self.guest_presses += presses as u64;
        {
            let mut state = self.state.borrow_mut();
            let now = state.now_ns();
            state.pacer.post_commit(now, Some(touch_ns));
        }
        Ok(presses > 0)
    }

    /// Advance the touch clock: gesture timers, stepper
    /// auto-repeat, scroll deceleration.
    pub fn tick(&mut self, ms: u64) -> Result<bool, String> {
        let _guard = self.bridge.activate();
        let presses =
            bridge_tick(&self.state, &mut self.bridge.core, ms).map_err(|e| e.to_string())?;
        self.guest_presses += presses as u64;
        Ok(presses > 0)
    }

    /// Deliver lifecycle steps from the bridge state
    /// machine (Home, return) to guest code: the app
    /// delegate selector and the UIApplication
    /// notification for each step, with applicationState
    /// moving the way UIKit moves it.
    pub fn deliver_lifecycle(&mut self, events: &[crate::lifecycle::LifecycleEvent]) {
        let _guard = self.bridge.activate();
        for event in events {
            bridge_lifecycle_event(&self.state, &mut self.bridge.core, *event);
        }
    }

    /// Deliver a completed left-edge back: pop the visible
    /// navigation stack the way a completed interactive
    /// pop does. Returns whether a pop happened; at a
    /// navigation root (or with no visible stack) nothing
    /// pops and the guest stays foreground, as on iOS.
    pub fn deliver_edge_back(&mut self) -> bool {
        if self.window_handle == 0 {
            return false;
        }
        let _guard = self.bridge.activate();
        let popped = bridge_edge_back(&self.state, &mut self.bridge.core, self.window_handle);
        if popped {
            let mut state = self.state.borrow_mut();
            let now = state.now_ns();
            state.pacer.post_commit(now, None);
        }
        popped
    }

    /// Type text into the first responder.
    pub fn keyboard_input(&mut self, text: &str) -> Result<(), String> {
        let _guard = self.bridge.activate();
        bridge_keyboard_insert(&self.state, &mut self.bridge.core, text)
            .map_err(|e| e.to_string())
    }

    /// Delete backward in the first responder.
    pub fn keyboard_delete(&mut self) -> Result<(), String> {
        let _guard = self.bridge.activate();
        bridge_keyboard_delete(&self.state, &mut self.bridge.core).map_err(|e| e.to_string())
    }

    /// The return key in the first responder.
    pub fn keyboard_return(&mut self) -> Result<(), String> {
        let _guard = self.bridge.activate();
        bridge_keyboard_return(&self.state, &mut self.bridge.core).map_err(|e| e.to_string())
    }

    /// A two-touch pinch/rotation update at a window point.
    pub fn two_touch(&mut self, x: f32, y: f32, scale: f64, rotation: f64) -> Result<bool, String> {
        if self.window_handle == 0 {
            return Err("no guest window".to_string());
        }
        let _guard = self.bridge.activate();
        {
            let mut state = self.state.borrow_mut();
            // A two-touch update is its own touch sequence
            // for the simultaneous-recognition gate.
            state.gesture_fired_this_touch.clear();
            let backing = uikit::ViewId(self.window_handle as u32);
            let hit = state
                .uikit
                .hit_test(backing, coregraphics::CGPoint::new(x, y))
                .unwrap_or(backing);
            let chain = view_chain(&state, hit);
            for view in chain {
                uikit::wave2::misc::gesture_two_touch(&mut state.uikit, view, scale, rotation);
            }
        }
        let presses = drain_uikit_pending(&self.state, &mut self.bridge.core);
        self.guest_presses += presses as u64;
        Ok(presses > 0)
    }

    /// Presses delivered to a target/action handler so far.
    pub fn guest_presses(&self) -> u64 {
        self.guest_presses
    }

    /// Guest IMP calls so far, live (the launch report holds
    /// the count at launch time).
    pub fn guest_imp_calls(&self) -> u64 {
        self.bridge.core.guest_imp_calls
    }

    /// Message dispatches so far, live.
    pub fn dispatch_count(&self) -> usize {
        self.bridge.core.dispatch_total as usize
    }

    /// Selectors no class implemented, live.
    pub fn unknown_dispatches(&self) -> Vec<(String, String)> {
        self.bridge.core.unknown_dispatches.clone()
    }

    /// P3 census: dispatches served by guest IMPs so far,
    /// (class, selector, count), most-used first. With the
    /// survey-stub image loaded this is the trap census: the
    /// selectors real apps call that no real implementation
    /// covers yet.
    pub fn guest_imp_dispatches(&self) -> Vec<(String, String, u64)> {
        aggregate_dispatch_routes(&self.bridge.core).0
    }

    /// P3 census: dispatches served by host HLE routing so
    /// far, (class, selector, count), most-used first.
    pub fn host_dispatches(&self) -> Vec<(String, String, u64)> {
        aggregate_dispatch_routes(&self.bridge.core).1
    }

    /// P3 census: dispatches served by survey trap IMPs
    /// (stub classes only), (class, selector, count),
    /// most-used first. This is the port worklist: selectors
    /// no real implementation covers yet.
    pub fn trap_dispatches(&self) -> Vec<(String, String, u64)> {
        let core = &self.bridge.core;
        let counts: HashMap<(String, String), u64> = core
            .trap_counts
            .iter()
            .map(|((class_id, selector_id), count)| {
                (
                    (
                        core.intern_name(*class_id).to_string(),
                        core.intern_name(*selector_id).to_string(),
                    ),
                    *count,
                )
            })
            .collect();
        let mut out: Vec<(String, String, u64)> = counts
            .into_iter()
            .map(|((class, selector), count)| (class, selector, count))
            .collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
        out
    }

    /// Walk the guest window's view tree for verification.
    pub fn ui_stats(&self) -> UiStats {
        let state = self.state.borrow();
        let mut stats = UiStats {
            buttons: 0,
            label_texts: Vec::new(),
            subviews: 0,
        };
        if self.window_handle == 0 {
            return stats;
        }
        let Ok(root) = state.uikit.root_view(uikit::WindowId(self.window_handle as u32)) else {
            return stats;
        };
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Ok(view) = state.uikit.view(id) else {
                continue;
            };
            if id != root {
                stats.subviews += 1;
            }
            if state.uikit.buttons.contains_key(&id) {
                stats.buttons += 1;
            }
            if let Some(label) = state.uikit.labels.get(&id) {
                stats.label_texts.push(label.text.clone());
            }
            stack.extend(view.subviews.iter().copied());
        }
        stats
    }

    /// Button rects in root-view coordinates with titles, for
    /// pixel verification.
    pub fn button_rects(&self) -> Vec<(f32, f32, f32, f32, String)> {
        let state = self.state.borrow();
        let mut rects = Vec::new();
        if self.window_handle == 0 {
            return rects;
        }
        let backing = uikit::ViewId(self.window_handle as u32);
        let frames = state.uikit.layout_frames(backing);
        let mut stack = vec![backing];
        while let Some(id) = stack.pop() {
            let Ok(view) = state.uikit.view(id) else {
                continue;
            };
            if let Some(button) = state.uikit.buttons.get(&id) {
                let frame = state.uikit.frame_in_window(id, &frames);
                rects.push((
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                    button.title.clone(),
                ));
            }
            stack.extend(view.subviews.iter().copied());
        }
        rects
    }

    /// Label texts with laid-out window rects, for probes
    /// that tap by content.
    pub fn label_rects(&self) -> Vec<(String, f32, f32, f32, f32)> {
        let state = self.state.borrow();
        let mut out = Vec::new();
        if self.window_handle == 0 {
            return out;
        }
        let backing = uikit::ViewId(self.window_handle as u32);
        let frames = state.uikit.layout_frames(backing);
        let mut stack = vec![backing];
        while let Some(id) = stack.pop() {
            let Ok(view) = state.uikit.view(id) else {
                continue;
            };
            stack.extend(view.subviews.iter().copied());
            if let Some(label) = state.uikit.labels.get(&id) {
                if !label.text.is_empty() {
                    let frame = state.uikit.frame_in_window(id, &frames);
                    out.push((
                        label.text.clone(),
                        frame.origin.x,
                        frame.origin.y,
                        frame.size.width,
                        frame.size.height,
                    ));
                }
            }
        }
        out
    }

    /// Laid-out window rects of views of one UIKit class.
    pub fn rects_of_class(&self, class: &str) -> Vec<(f32, f32, f32, f32)> {
        let state = self.state.borrow();
        let mut out = Vec::new();
        if self.window_handle == 0 {
            return out;
        }
        let backing = uikit::ViewId(self.window_handle as u32);
        let frames = state.uikit.layout_frames(backing);
        let mut stack = vec![backing];
        while let Some(id) = stack.pop() {
            let Ok(view) = state.uikit.view(id) else {
                continue;
            };
            stack.extend(view.subviews.iter().copied());
            if state.uikit.handle_class(id.0 as u64).as_deref() == Some(class) {
                let frame = state.uikit.frame_in_window(id, &frames);
                out.push((
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                ));
            }
        }
        out
    }
}

/// Coverage classification against a scratch bridge: answers
/// what the launch path would do with a class, selector, or
/// symbol, without running guest code. Symbol classification
/// calls the real resolver on the scratch bridge, so it cannot
/// drift from bind behavior.
pub struct CoverageProbe {
    bridge: DirectBridge,
    state: Rc<RefCell<HleState>>,
}

impl CoverageProbe {
    pub fn new() -> Result<Self, BridgeError> {
        let state = Rc::new(RefCell::new(HleState::new()));
        let mut bridge = DirectBridge::new(
            Box::new(HleDispatcher {
                state: state.clone(),
            }),
            Box::new(HleCFns {
                state: state.clone(),
            }),
        )?;
        {
            let state_ref = state.borrow();
            pre_register_classes(&mut bridge.core, &state_ref);
        }
        Ok(Self { bridge, state })
    }

    pub fn superclass_of(&self, name: &str) -> Option<String> {
        self.state.borrow().superclass_of(name)
    }

    pub fn is_uikit_class(&self, name: &str) -> bool {
        self.state.borrow().is_uikit_class(name)
    }

    pub fn is_foundation_class(&self, name: &str) -> bool {
        self.state.borrow().is_foundation_class(name)
    }

    /// True when dispatch routing exists for the class;
    /// false means placeholder (basics + zero returns).
    pub fn class_routed(&self, name: &str) -> bool {
        self.state.borrow().is_routed(name)
    }

    /// True when the symbol binds to a real HLE entry;
    /// false means it would bind to a bulk trap stub.
    pub fn symbol_real(&mut self, name: &str) -> bool {
        let mut state = self.state.borrow_mut();
        resolve_hle_symbol(&mut self.bridge.core, &mut state, name).is_some()
    }

    /// True when dispatch would find an implementation for
    /// (class, selector): NSObject basics, registry methods
    /// along the superclass chain, dispatcher extras, and the
    /// hand-routed classes.
    pub fn selector_covered(&self, class: &str, selector: &str) -> bool {
        if BASICS.contains(&selector) {
            return true;
        }
        let state = self.state.borrow();
        let mut current = Some(class.to_string());
        for _ in 0..32 {
            let Some(name) = current else { break };
            for registry in [&state.uikit.objc, &state.foundation.objc] {
                if let Some(class_id) = registry.class_id(&name) {
                    if let Some(registered) = registry.class(class_id) {
                        if registered.methods.iter().any(|m| m.name == selector) {
                            return true;
                        }
                    }
                }
            }
            if foundation_extra(&name, selector) {
                return true;
            }
            let hand_routed = match name.as_str() {
                "UIApplication" => matches!(
                    selector,
                    "sharedApplication"
                        | "delegate"
                        | "setDelegate:"
                        | "keyWindow"
                        | "windows"
                        | "applicationState"
                        | "openURL:"
                ),
                "UIResponder" => {
                    selector.starts_with("touches")
                        || selector.starts_with("motion")
                        || selector.starts_with("presses")
                        || matches!(
                            selector,
                            "nextResponder"
                                | "canBecomeFirstResponder"
                                | "becomeFirstResponder"
                                | "resignFirstResponder"
                                | "isFirstResponder"
                                | "inputView"
                                | "inputAccessoryView"
                                | "undoManager"
                                | "remoteControlReceivedWithEvent:"
                        )
                }
                "NSUserDefaults" => matches!(
                    selector,
                    "standardUserDefaults"
                        | "objectForKey:"
                        | "stringForKey:"
                        | "integerForKey:"
                        | "boolForKey:"
                        | "doubleForKey:"
                        | "setObject:forKey:"
                        | "setInteger:forKey:"
                        | "setBool:forKey:"
                        | "setDouble:forKey:"
                        | "removeObjectForKey:"
                        | "synchronize"
                ),
                _ => false,
            };
            if hand_routed {
                return true;
            }
            current = state.superclass_of(&name);
        }
        false
    }

    /// Every class the runtime registries know, routed or
    /// not: the runtime side of the registry union.
    pub fn runtime_classes(&self) -> Vec<String> {
        let state = self.state.borrow();
        let mut names: Vec<String> = Vec::new();
        for class in &state.uikit.objc.classes {
            names.push(class.name.clone());
        }
        for class in &state.foundation.objc.classes {
            names.push(class.name.clone());
        }
        for extra in [
            "UIResponder",
            "UIApplication",
            "NSUserDefaults",
            "NSValue",
            "NSString",
            "NSMutableString",
        ] {
            names.push(extra.to_string());
        }
        names.sort();
        names.dedup();
        names
    }

    /// The set of (class, selector) pairs dispatch can
    /// implement, inheritance included: registry methods
    /// along each class's superclass chain, NSObject basics
    /// on every class, dispatcher extras, and hand-routed
    /// selectors. Computed once for registry coverage.
    pub fn covered_selector_set(&self) -> std::collections::HashSet<(String, String)> {
        let mut covered = std::collections::HashSet::new();
        let state = self.state.borrow();
        // Methods declared per registry class.
        let mut declared: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for registry in [&state.uikit.objc, &state.foundation.objc] {
            for class in &registry.classes {
                let entry = declared.entry(class.name.clone()).or_default();
                for method in &class.methods {
                    entry.push(method.name.clone());
                }
            }
        }
        // Every class that could receive a selector: runtime
        // classes plus the full registry surface.
        let mut classes: Vec<String> = declared.keys().cloned().collect();
        for (_, name, _) in api_registry::CLASSES {
            classes.push(name.to_string());
        }
        classes.sort();
        classes.dedup();
        for class in &classes {
            for basic in BASICS {
                covered.insert((class.clone(), basic.to_string()));
            }
            let mut current = Some(class.clone());
            for _ in 0..32 {
                let Some(name) = current else { break };
                if let Some(methods) = declared.get(&name) {
                    for method in methods {
                        covered.insert((class.clone(), method.clone()));
                    }
                }
                current = state.superclass_of(&name);
                if current.as_deref() == Some(name.as_str()) {
                    break;
                }
            }
        }
        // Dispatcher extras and hand-routed selectors are
        // per-class; probe the classes they apply to.
        let mut registered: std::collections::HashMap<&str, Vec<&str>> =
            std::collections::HashMap::new();
        for (_, owner, selector, _) in api_registry::SELECTORS {
            registered.entry(owner).or_default().push(selector);
        }
        for class in &classes {
            if let Some(selectors) = registered.get(class.as_str()) {
                for selector in selectors {
                    if foundation_extra(class, selector) {
                        covered.insert((class.clone(), selector.to_string()));
                    }
                }
            }
        }
        for (class, selectors) in [
            (
                "UIApplication",
                &[
                    "sharedApplication",
                    "delegate",
                    "setDelegate:",
                    "keyWindow",
                    "windows",
                    "applicationState",
                    "openURL:",
                ][..],
            ),
            (
                "NSUserDefaults",
                &[
                    "standardUserDefaults",
                    "objectForKey:",
                    "stringForKey:",
                    "integerForKey:",
                    "boolForKey:",
                    "doubleForKey:",
                    "setObject:forKey:",
                    "setInteger:forKey:",
                    "setBool:forKey:",
                    "setDouble:forKey:",
                    "removeObjectForKey:",
                    "synchronize",
                ][..],
            ),
        ] {
            for selector in selectors {
                covered.insert((class.to_string(), selector.to_string()));
            }
        }
        covered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc_runtime::bridge::MsgSendArgs;

    fn test_bridge() -> (DirectBridge, Rc<RefCell<HleState>>) {
        let state = Rc::new(RefCell::new(HleState::new()));
        let mut bridge = DirectBridge::new(
            Box::new(HleDispatcher {
                state: state.clone(),
            }),
            Box::new(HleCFns {
                state: state.clone(),
            }),
        )
        .unwrap();
        {
            let state_ref = state.borrow();
            pre_register_classes(&mut bridge.core, &state_ref);
        }
        (bridge, state)
    }

    fn call(
        class: &str,
        is_class_method: bool,
        object: Option<u64>,
        object_addr: u64,
        selector: &str,
        ints: [u64; 6],
    ) -> MsgCall {
        MsgCall {
            class: class.to_string(),
            is_class_method,
            object,
            object_addr,
            selector: selector.to_string(),
            args: MsgSendArgs {
                ints,
                floats: [0; 8],
                stack: [0; 8],
            },
            super_class: None,
            stret_dest: 0,
        }
    }

    #[test]
    fn guest_return_converts_by_type_encoding() {
        let (mut bridge, _state) = test_bridge();
        let core = &mut bridge.core;
        let ret = GuestReturn {
            x0: 7,
            x1: 9,
            v: [
                1.5f64.to_bits() as u128,
                2.5f64.to_bits() as u128,
                3.5f64.to_bits() as u128,
                4.5f64.to_bits() as u128,
                0,
                0,
                0,
                0,
            ],
        };
        assert!(matches!(
            convert_guest_return(core, "v@:", &ret, 0),
            MsgSendResult::Void
        ));
        assert!(matches!(
            convert_guest_return(core, "d@:", &ret, 0),
            MsgSendResult::Double(d) if d == 1.5
        ));
        assert!(matches!(
            convert_guest_return(core, "{CGRect={CGPoint=dd}{CGSize=dd}}@:", &ret, 0),
            MsgSendResult::Rect(a, b, c, d) if (a, b, c, d) == (1.5, 2.5, 3.5, 4.5)
        ));
        assert!(matches!(
            convert_guest_return(core, "{_NSRange=QQ}@:", &ret, 0),
            MsgSendResult::Pair(7, 9)
        ));
        assert!(matches!(
            convert_guest_return(core, "@@:", &ret, 0),
            MsgSendResult::Value(7)
        ));
        // Stret struct returns read back from the destination.
        let dest = core.data_alloc(48, 8);
        for (i, value) in [1.0, 0.0, 0.0, 2.0, 3.0, 4.0].iter().enumerate() {
            core.write_u64(dest + (i as u64) * 8, f64::to_bits(*value));
        }
        assert!(matches!(
            convert_guest_return(core, "{CGAffineTransform=dddddd}@:", &ret, dest),
            MsgSendResult::AffineTransform(a, b, c, d, tx, ty)
                if (a, b, c, d, tx, ty) == (1.0, 0.0, 0.0, 2.0, 3.0, 4.0)
        ));
        assert!(matches!(
            convert_guest_return(core, "{Unknown=dddddddd}@:", &ret, dest),
            MsgSendResult::StructWritten
        ));
    }

    #[test]
    fn bind_table_covers_the_generic_symbol_list() {
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
        // Calculator imports.
        for name in [
            "_objc_msgSend",
            "_objc_msgSendSuper2",
            "_objc_autoreleasePoolPush",
            "_objc_autoreleasePoolPop",
            "_objc_setProperty_nonatomic",
            "_UIApplicationMain",
            "_NSStringFromClass",
            "___CFConstantStringClassReference",
            "__objc_empty_cache",
            "dyld_stub_binder",
            "_OBJC_CLASS_$_UIWindow",
            "_OBJC_CLASS_$_UILabel",
            "_OBJC_CLASS_$_UIButton",
            "_OBJC_CLASS_$_UIColor",
            "_OBJC_CLASS_$_UIFont",
            "_OBJC_CLASS_$_UIScreen",
            "_OBJC_CLASS_$_UIViewController",
            "_OBJC_CLASS_$_UIResponder",
            "_OBJC_CLASS_$_NSString",
            "_OBJC_CLASS_$_NSMutableString",
            "_OBJC_CLASS_$_NSNumber",
            "_OBJC_METACLASS_$_UIResponder",
        ] {
            assert!(
                resolve_hle_symbol(&mut bridge.core, &mut state, name).is_some(),
                "{name} unresolved"
            );
        }
        // Generic coverage from the R1 brief (SPYTube audit list).
        for name in [
            "_objc_retain",
            "_objc_release",
            "_objc_autorelease",
            "_objc_retainAutorelease",
            "_objc_retainAutoreleasedReturnValue",
            "_objc_autoreleaseReturnValue",
            "_objc_unsafeClaimAutoreleasedReturnValue",
            "_objc_storeStrong",
            "_objc_alloc",
            "_objc_alloc_init",
            "_objc_enumerationMutation",
            "_objc_retainBlock",
            "_objc_setProperty_nonatomic_copy",
            "_objc_copyWeak",
            "_objc_destroyWeak",
            "_objc_initWeak",
            "_objc_loadWeakRetained",
            "_objc_getAssociatedObject",
            "_objc_setAssociatedObject",
            "_objc_sync_enter",
            "_objc_sync_exit",
            "_NSClassFromString",
            "_CGAffineTransformMakeScale",
            "_CGAffineTransformMakeTranslation",
            "_UIAccessibilityIsReduceMotionEnabled",
            "_arc4random_uniform",
            "_dispatch_async",
            "_dispatch_once",
            "_dispatch_after",
            "_dispatch_time",
            "_dispatch_get_global_queue",
            "_dispatch_group_create",
            "_dispatch_group_enter",
            "_dispatch_group_leave",
            "_dispatch_group_notify",
            "__Block_object_assign",
            "__Block_object_dispose",
            "___stack_chk_fail",
            "_Unwind_Resume",
            "___objc_personality_v0",
            "___NSDictionary0__",
            "___NSArray0__",
            "__NSConcreteStackBlock",
            "__NSConcreteGlobalBlock",
            "___stack_chk_guard",
            "__dispatch_main_q",
            "_CGAffineTransformIdentity",
            "_CGPointZero",
            "_CGRectZero",
            "_UIEdgeInsetsZero",
            "_UIFontWeightBlack",
            "_UIFontWeightMedium",
            "_UIFontWeightSemibold",
            "_NSFontAttributeName",
            "_NSForegroundColorAttributeName",
            "_NSStrokeColorAttributeName",
            "_NSStrokeWidthAttributeName",
            "_NSParagraphStyleAttributeName",
            "_NSLocalizedDescriptionKey",
            "_NSURLSessionDownloadTaskResumeData",
            "_AVAudioSessionCategoryPlayback",
            "_UIAccessibilityTraitButton",
        ] {
            assert!(
                resolve_hle_symbol(&mut bridge.core, &mut state, name).is_some(),
                "{name} unresolved"
            );
        }
        // Placeholder classes resolve to class structs.
        for name in [
            "_OBJC_CLASS_$_AVPlayer",
            "_OBJC_CLASS_$_WKWebView",
            "_OBJC_CLASS_$_NSURLSession",
            "_OBJC_CLASS_$_NSAttributedString",
            "_OBJC_CLASS_$_NSCache",
            "_OBJC_CLASS_$_UIApplication",
        ] {
            assert!(
                resolve_hle_symbol(&mut bridge.core, &mut state, name).is_some(),
                "{name} unresolved"
            );
        }
        assert!(state.placeholders.contains("AVPlayer"));
        assert!(state.placeholders.contains("WKWebView"));
        assert!(!state.placeholders.contains("UIApplication"));
    }

    #[test]
    fn placeholder_alloc_returns_a_generic_object() {
        let (mut bridge, cell) = test_bridge();
        // AVPlayer is a placeholder: no routing.
        assert!(!cell.borrow().is_routed("AVPlayer"));
        let class_addr = {
            let superclass = cell.borrow().superclass_of("AVPlayer");
            bridge
                .core
                .register_hle_class("AVPlayer", superclass.as_deref())
        };
        let allocated = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("AVPlayer", true, None, class_addr, "alloc", [0; 6]),
        )
        .unwrap();
        let (handle, addr) = match allocated {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "AVPlayer");
                (handle, bridge.core.object_addr_for("AVPlayer", handle))
            }
            other => panic!("placeholder alloc returned {other:?}"),
        };
        let inited = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("AVPlayer", false, Some(handle), addr, "init", [0; 6]),
        )
        .unwrap();
        // init returns self: the same generic object.
        assert_eq!(
            inited,
            MsgSendResult::Object {
                class: "AVPlayer".to_string(),
                handle,
            },
            "init returns self"
        );
        // Unimplemented selectors are typed errors at dispatch
        // level; the bridge turns them into zero + census.
        let play = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("AVPlayer", false, Some(handle), addr, "play", [0; 6]),
        );
        assert!(
            matches!(play, Err(BridgeError::UnknownSelector { .. })),
            "play returned {play:?}"
        );
    }

    #[test]
    fn fired_action_delivery_reaches_the_target() {
        let (mut bridge, cell) = test_bridge();
        let (sender_button, target_button, target_addr) = {
            let mut state = cell.borrow_mut();
            let sender = state
                .uikit
                .create_button(coregraphics::CGRect::new(0.0, 0.0, 80.0, 30.0), "Send")
                .unwrap();
            let target = state
                .uikit
                .create_button(coregraphics::CGRect::new(0.0, 40.0, 80.0, 30.0), "Target")
                .unwrap();
            let addr = bridge.core.object_addr_for("UIButton", target.0 as u64);
            (sender, target, addr)
        };
        let fired = |target: u64, action: &str, events: u64| uikit::FiredAction {
            button: sender_button,
            target,
            action: action.to_string(),
            events,
        };
        // A TouchUpInside action runs on the target.
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(target_addr, "press", TOUCH_UP_INSIDE)],
        )
        .unwrap();
        assert!(delivered, "press delivered to the target button");
        assert_eq!(cell.borrow().uikit.buttons[&target_button].tap_count, 1);
        // Other control events deliver to their handlers too
        // (UIControl fires every registered event); only the
        // press count is TouchUpInside-only.
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(target_addr, "press", 1 << 0)],
        )
        .unwrap();
        assert!(!delivered, "touch-down is not a press");
        assert_eq!(cell.borrow().uikit.buttons[&target_button].tap_count, 2);
        // A nil target searches the responder chain: the
        // sender implements press, so it receives its own
        // action. An unresolvable target delivers nothing.
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(0, "press", TOUCH_UP_INSIDE)],
        )
        .unwrap();
        assert!(delivered, "nil target reaches the sender");
        assert_eq!(cell.borrow().uikit.buttons[&sender_button].tap_count, 1);
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(0xdead_beef, "press", TOUCH_UP_INSIDE)],
        )
        .unwrap();
        assert!(!delivered, "unresolvable target delivers nothing");
        // An action the target does not implement is a miss,
        // recorded in the census, never a delivery.
        let census_before = bridge.core.unknown_dispatches.len();
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(target_addr, "noSuchAction:", TOUCH_UP_INSIDE)],
        )
        .unwrap();
        assert!(!delivered, "unknown action is not a delivery");
        assert_eq!(bridge.core.unknown_dispatches.len(), census_before + 1);
        assert_eq!(
            bridge.core.unknown_dispatches.last().unwrap().1,
            "noSuchAction:"
        );
    }

    #[test]
    fn bulk_fallback_binds_unknown_symbols_and_census_counts() {
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
        assert!(resolve_hle_symbol(&mut bridge.core, &mut state, "_no_such_fn_xyz").is_none());
        let addr = bridge.core.bulk_stub_addr("_no_such_fn_xyz");
        assert_ne!(addr, 0);
        assert_eq!(bridge.core.bulk_stub_name(0), Some("_no_such_fn_xyz"));

        bridge.core.log_dispatch("AVPlayer", "play", false);
        bridge.core.log_dispatch("AVPlayer", "play", false);
        bridge.core.log_dispatch("UILabel", "setText:", true);
        *bridge
            .core
            .bulk_trap_hits
            .entry("_no_such_fn_xyz".to_string())
            .or_insert(0) += 3;
        let (census, traps) = crate::audit::census_from_core(&bridge.core);
        assert_eq!(census.len(), 2);
        assert_eq!(census[0].selector, "play");
        assert_eq!(census[0].count, 2);
        assert!(!census[0].implemented);
        let missing = crate::audit::missing_by_use(&census, &traps);
        assert_eq!(missing[0], ("_no_such_fn_xyz".to_string(), 3));
        assert_eq!(missing[1], ("[AVPlayer play]".to_string(), 2));
    }

    #[test]
    fn cf_constant_string_dispatches_as_nsstring() {
        let (mut bridge, cell) = test_bridge();
        let text = "42.5";
        let cstr = bridge.core.data_slot(text.as_bytes());
        let cf = bridge.core.data_alloc(32, 8);
        bridge.core.write_u64(cf, bridge.core.cfstring_isa());
        bridge.core.write_u64(cf + 8, 0x7c8);
        bridge.core.write_u64(cf + 16, cstr);
        bridge.core.write_u64(cf + 24, text.len() as u64);

        let length = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("NSString", false, None, cf, "length", [0; 6]),
        )
        .unwrap();
        assert_eq!(length, MsgSendResult::Value(4));
        let double = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("NSString", false, None, cf, "doubleValue", [0; 6]),
        )
        .unwrap();
        assert_eq!(double, MsgSendResult::Double(42.5));
        let equal = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("NSString", false, None, cf, "isEqualToString:", [cf, 0, 0, 0, 0, 0]),
        )
        .unwrap();
        assert_eq!(equal, MsgSendResult::Value(1));
    }

    #[test]
    fn uikit_label_round_trip() {
        let (mut bridge, cell) = test_bridge();
        let label_class = bridge.core.class_object("UILabel").unwrap();
        let allocated = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("UILabel", true, None, label_class, "alloc", [0; 6]),
        )
        .unwrap();
        let (handle, addr) = match allocated {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "UILabel");
                (handle, bridge.core.object_addr_for("UILabel", handle))
            }
            other => panic!("alloc returned {other:?}"),
        };
        let mut init = call("UILabel", false, Some(handle), addr, "initWithFrame:", [0; 6]);
        init.args.floats[0] = 10.0f64.to_bits() as u128;
        init.args.floats[1] = 0.0f64.to_bits() as u128;
        init.args.floats[2] = 300.0f64.to_bits() as u128;
        init.args.floats[3] = 90.0f64.to_bits() as u128;
        dispatch_call(&cell, &mut bridge.core, &init).unwrap();
        let frame = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("UILabel", false, Some(handle), addr, "frame", [0; 6]),
        )
        .unwrap();
        assert_eq!(frame, MsgSendResult::Rect(10.0, 0.0, 300.0, 90.0));

        let text = "0";
        let cstr = bridge.core.data_slot(text.as_bytes());
        let cf = bridge.core.data_alloc(32, 8);
        bridge.core.write_u64(cf, bridge.core.cfstring_isa());
        bridge.core.write_u64(cf + 16, cstr);
        bridge.core.write_u64(cf + 24, text.len() as u64);
        dispatch_call(
            &cell,
            &mut bridge.core,
            &call("UILabel", false, Some(handle), addr, "setText:", [cf, 0, 0, 0, 0, 0]),
        )
        .unwrap();
        let got = dispatch_call(
            &cell,
            &mut bridge.core,
            &call("UILabel", false, Some(handle), addr, "text", [0; 6]),
        )
        .unwrap();
        match got {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "NSString");
                assert_eq!(
                    cell.borrow()
                        .foundation
                        .nsstring_value(ObjectId(handle))
                        .as_deref(),
                    Some("0")
                );
            }
            other => panic!("text returned {other:?}"),
        }
    }

    #[test]
    fn format_string_consumes_stack_arguments() {
        let (mut bridge, cell) = test_bridge();
        let fmt = "%d+%f";
        let cstr = bridge.core.data_slot(fmt.as_bytes());
        let cf = bridge.core.data_alloc(32, 8);
        bridge.core.write_u64(cf, bridge.core.cfstring_isa());
        bridge.core.write_u64(cf + 16, cstr);
        bridge.core.write_u64(cf + 24, fmt.len() as u64);
        let class_addr = bridge.core.class_object("NSString").unwrap();
        let mut format_call = call(
            "NSString",
            true,
            None,
            class_addr,
            "stringWithFormat:",
            [cf, 0, 0, 0, 0, 0],
        );
        format_call.args.stack[0] = 7;
        format_call.args.stack[1] = 2.5f64.to_bits();
        let result = dispatch_call(&cell, &mut bridge.core, &format_call).unwrap();
        match result {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "NSString");
                assert_eq!(
                    cell.borrow()
                        .foundation
                        .nsstring_value(ObjectId(handle))
                        .as_deref(),
                    Some("7+2.500000")
                );
            }
            other => panic!("stringWithFormat: returned {other:?}"),
        }
    }

    #[test]
    fn nsstring_from_class_reads_the_class_struct() {
        let (mut bridge, cell) = test_bridge();
        let class_addr = bridge.core.class_object("UILabel").unwrap();
        let mut gate = DirectGate {
            kind: kind::C_FN,
            index: c_fn::NS_STRING_FROM_CLASS as u64,
            x: [class_addr, 0, 0, 0, 0, 0, 0, 0, 0],
            _pad: 0,
            v: [0; 8],
            sp: 0,
            lr: 0,
        };
        call_c_fn(&cell, &mut bridge.core, c_fn::NS_STRING_FROM_CLASS, &mut gate).unwrap();
        assert_eq!(
            cell.borrow_mut()
                .nsstring_value_of(&mut bridge.core, gate.x[0])
                .as_deref(),
            Some("UILabel")
        );
    }

    // --- Wave 1 bridge tests ---

    #[test]
    fn wave1_encoding_parser_and_sizes() {
        let (ret, args) = parse_method_types("@@:@qd{_NSRange=QQ}");
        assert_eq!(ret, "@");
        assert_eq!(args, vec!["@", "q", "d", "{_NSRange=QQ}"]);
        let (ret, args) = parse_method_types("v@:r*^@");
        assert_eq!(ret, "v");
        assert_eq!(args, vec!["*", "^@"]);
        assert_eq!(type_size("{_NSRange=QQ}"), 16);
        assert_eq!(type_size("{CGRect={CGPoint=dd}{CGSize=dd}}"), 32);
        assert_eq!(type_size("{NSDecimal=cI[8S]}"), 24);
        assert_eq!(type_size("{NSOperatingSystemVersion=qqq}"), 24);
        assert_eq!(type_size("[4i]"), 16);
        assert_eq!(hfa_info("{CGRect={CGPoint=dd}{CGSize=dd}}"), Some((true, 4)));
        assert_eq!(hfa_info("{_NSRange=QQ}"), None);
        assert_eq!(
            error_arg_index(Some("c@:@^@"), "writeToFile:error:"),
            Some(1)
        );
        assert_eq!(error_arg_index(Some("c@:@"), "writeToFile:"), None);
    }

    #[test]
    fn wave1_typed_argument_conversion() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        let mut state = cell.borrow_mut();
        let string_id = state.foundation.nsstring("hello");
        let string_addr = state.addr_of(core, string_id);
        let mut msg = call("NSString", false, None, string_addr, "test:", [string_addr, 42, 0, 0, 0, 0]);
        msg.args.floats[0] = 2.5f64.to_bits() as u128;
        let args = convert_foundation_args(&mut state, core, &msg, Some("@@:@qd"));
        assert!(matches!(args[0], FoundationValue::Object(id) if id == string_id));
        assert!(matches!(args[1], FoundationValue::Int(42)));
        assert!(matches!(args[2], FoundationValue::Double(d) if d == 2.5));
        // Selector and C-string conversions.
        let sel = core.intern_selector("length");
        let cstr = core.data_slot(b"types\0");
        let msg2 = call("X", false, None, string_addr, "test:", [sel, cstr, 0, 0, 0, 0]);
        let args2 = convert_foundation_args(&mut state, core, &msg2, Some("v@::r*"));
        assert!(matches!(&args2[0], FoundationValue::String(s) if s == "length"));
        match &args2[1] {
            FoundationValue::Object(id) => {
                assert_eq!(state.foundation.string_value(*id).as_deref(), Some("types"));
            }
            other => panic!("expected object, got {other:?}"),
        }
    }

    #[test]
    fn wave1_result_conversion() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        let mut state = cell.borrow_mut();
        let msg = call("X", false, None, 0, "selector", [0; 6]);
        let result = foundation_result(
            &mut state,
            core,
            FoundationValue::String("compare:".to_string()),
            Some(":@:"),
            &msg,
        );
        match result {
            MsgSendResult::Value(addr) => {
                assert_eq!(core.selector_name(addr).unwrap(), "compare:");
            }
            other => panic!("expected value, got {other:?}"),
        }
        let result = foundation_result(
            &mut state,
            core,
            FoundationValue::String("q@:".to_string()),
            Some("r*@:"),
            &msg,
        );
        match result {
            MsgSendResult::Value(addr) => {
                assert_eq!(core.read_cstr(addr).unwrap(), "q@:");
            }
            other => panic!("expected value, got {other:?}"),
        }
        // StructBytes through stret.
        let dest = core.data_slot(&[0u8; 24]);
        let mut stret_msg = call("X", false, None, 0, "decimalValue", [0; 6]);
        stret_msg.stret_dest = dest;
        let result = foundation_result(
            &mut state,
            core,
            FoundationValue::StructBytes(vec![7u8; 24]),
            Some("{NSDecimal=cI[8S]}@:"),
            &stret_msg,
        );
        assert!(matches!(result, MsgSendResult::StructWritten));
        assert_eq!(core.read_bytes(dest, 24).unwrap(), vec![7u8; 24]);
        // Zero result for NSRange failure is {NSNotFound, 0}.
        assert!(matches!(
            zero_result(core, Some("{_NSRange=QQ}@:"), &msg),
            MsgSendResult::Pair(u64::MAX, 0)
        ));
    }

    #[test]
    fn wave1_format_expansion() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        let mut state = cell.borrow_mut();
        let name = state.foundation.nsstring("calc");
        let name_addr = state.addr_of(core, name);
        let mut msg = call("NSString", true, None, 0, "stringWithFormat:", [0; 6]);
        msg.args.stack[0] = name_addr;
        msg.args.stack[1] = 7;
        msg.args.stack[2] = 2.5f64.to_bits();
        let mut cursor = ValueCursor::stack(&msg);
        let values = expand_format_values(&mut state, core, "%@=%d %.1f", &mut cursor);
        assert_eq!(values.len(), 3);
        assert!(matches!(values[0], FoundationValue::Object(id) if id == name));
        assert!(matches!(values[1], FoundationValue::Int(7)));
        assert!(matches!(values[2], FoundationValue::Double(d) if d == 2.5));
        let formatted = state.foundation.format_string("%@=%d %.1f", &values).unwrap();
        assert_eq!(formatted, "calc=7 2.5");
    }

    #[test]
    fn wave1_fast_enumeration_and_memory_out() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        let mut state = cell.borrow_mut();
        let a = state.foundation.nsstring("a");
        let b = state.foundation.nsstring("b");
        let c = state.foundation.nsstring("c");
        let array = state.foundation.nsarray(&[a, b, c]);
        let array_addr = state.addr_of(core, array);
        let state_ptr = core.data_slot(&[0u8; 40]);
        let buffer = core.data_slot(&[0u8; 16]);
        let msg = call(
            "NSArray",
            false,
            None,
            array_addr,
            "countByEnumeratingWithState:objects:count:",
            [state_ptr, buffer, 2, 0, 0, 0],
        );
        let result = foundation_interception(&mut state, core, "NSArray", &msg, None)
            .unwrap()
            .unwrap();
        assert!(matches!(result, MsgSendResult::Value(2)));
        assert_eq!(core.read_u64(state_ptr).unwrap(), 2);
        assert_eq!(core.read_u64(state_ptr + 8).unwrap(), buffer);
        let first = core.read_u64(buffer).unwrap();
        assert_eq!(state.nsstring_value_of(core, first).as_deref(), Some("a"));
        // Second call returns the remainder.
        let result = foundation_interception(&mut state, core, "NSArray", &msg, None)
            .unwrap()
            .unwrap();
        assert!(matches!(result, MsgSendResult::Value(1)));
        // getCharacters:range: writes UTF-16 units.
        let string_id = state.foundation.nsstring("héllo");
        let string_addr = state.addr_of(core, string_id);
        let out = core.data_slot(&[0u8; 32]);
        let msg = call(
            "NSString",
            false,
            None,
            string_addr,
            "getCharacters:range:",
            [out, 1, 3, 0, 0, 0],
        );
        let result = foundation_interception(&mut state, core, "NSString", &msg, None)
            .unwrap()
            .unwrap();
        assert!(matches!(result, MsgSendResult::Void));
        let bytes = core.read_bytes(out, 6).unwrap();
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16_lossy(&units), "éll");
    }

    #[test]
    fn wave1_scanner_out_param() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        let mut state = cell.borrow_mut();
        let scan_text = state.foundation.nsstring("17x");
        let scanner = state
            .foundation
            .send_class_message(
                "NSScanner",
                "scannerWithString:",
                &[FoundationValue::Object(scan_text)],
            )
            .unwrap();
        let scanner_id = match scanner {
            FoundationValue::Object(id) => id,
            other => panic!("expected object, got {other:?}"),
        };
        let scanner_addr = state.addr_of(core, scanner_id);
        let out = core.data_slot(&[0u8; 8]);
        let msg = call("NSScanner", false, None, scanner_addr, "scanInt:", [out, 0, 0, 0, 0, 0]);
        let result = foundation_interception(&mut state, core, "NSScanner", &msg, None)
            .unwrap()
            .unwrap();
        assert!(matches!(result, MsgSendResult::Value(1)));
        assert_eq!(core.read_u64(out).unwrap() as u32, 17);
    }

    #[test]
    fn wave1_foundation_dispatch_end_to_end() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        // NSString length through the full dispatcher.
        let string_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsstring("wave1");
            state.addr_of(core, id)
        };
        let msg = call("NSString", false, None, string_addr, "length", [0; 6]);
        let result = foundation_dispatch(&cell, core, "NSString", &msg).unwrap();
        assert!(matches!(result, MsgSendResult::Value(5)));
        // NSMutableArray addObject: then count.
        let array_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsmutable_array();
            state.addr_of(core, id)
        };
        let msg = call(
            "NSMutableArray",
            false,
            None,
            array_addr,
            "addObject:",
            [string_addr, 0, 0, 0, 0, 0],
        );
        let _ = foundation_dispatch(&cell, core, "NSMutableArray", &msg).unwrap();
        let msg = call("NSMutableArray", false, None, array_addr, "count", [0; 6]);
        let result = foundation_dispatch(&cell, core, "NSMutableArray", &msg).unwrap();
        assert!(matches!(result, MsgSendResult::Value(1)));
        // Unknown selector stays unknown (chain walk continues).
        let msg = call("NSString", false, None, string_addr, "noSuchWave1Method", [0; 6]);
        assert!(foundation_dispatch(&cell, core, "NSString", &msg).is_err());
    }

    #[test]
    fn wave1_bridge_memory_and_block_interceptions() {
        let (mut bridge, cell) = test_bridge();
        let core = &mut bridge.core;
        // cStringUsingEncoding: returns encoded bytes.
        let string_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.nsstring("abc");
            state.addr_of(core, id)
        };
        let msg = call(
            "NSString",
            false,
            None,
            string_addr,
            "cStringUsingEncoding:",
            [4, 0, 0, 0, 0, 0],
        );
        let result = foundation_dispatch(&cell, core, "NSString", &msg).unwrap();
        let ptr = match result {
            MsgSendResult::Value(ptr) => ptr,
            other => panic!("expected pointer, got {other:?}"),
        };
        assert_eq!(core.read_bytes(ptr, 4).unwrap(), b"abc\0".to_vec());

        // NSDictionary getObjects:andKeys: fills both buffers.
        let dict_addr = {
            let mut state = cell.borrow_mut();
            let key = state.foundation.nsstring("k");
            let value = state.foundation.nsstring("v");
            let dict = state
                .foundation
                .send_class_message(
                    "NSDictionary",
                    "dictionaryWithObject:forKey:",
                    &[FoundationValue::Object(value), FoundationValue::Object(key)],
                )
                .unwrap();
            let dict_id = match dict {
                FoundationValue::Object(id) => id,
                _ => panic!("expected dict"),
            };
            state.addr_of(core, dict_id)
        };
        let objects_buf = core.data_slot(&[0u8; 8]);
        let keys_buf = core.data_slot(&[0u8; 8]);
        let msg = call(
            "NSDictionary",
            false,
            None,
            dict_addr,
            "getObjects:andKeys:",
            [objects_buf, keys_buf, 0, 0, 0, 0],
        );
        let _ = foundation_dispatch(&cell, core, "NSDictionary", &msg).unwrap();
        let object_addr = u64::from_le_bytes(
            core.read_bytes(objects_buf, 8).unwrap().try_into().unwrap(),
        );
        let key_addr =
            u64::from_le_bytes(core.read_bytes(keys_buf, 8).unwrap().try_into().unwrap());
        assert_ne!(object_addr, 0);
        assert_ne!(key_addr, 0);
        assert_ne!(object_addr, key_addr);

        // NSMutableData mutableBytes: guest writes are visible
        // to later Foundation reads.
        let data_addr = {
            let mut state = cell.borrow_mut();
            let id = state.foundation.make_mutable_data(vec![1, 2, 3]);
            state.addr_of(core, id)
        };
        let msg = call("NSMutableData", false, None, data_addr, "mutableBytes", [0; 6]);
        let result = foundation_dispatch(&cell, core, "NSMutableData", &msg).unwrap();
        let bytes_ptr = match result {
            MsgSendResult::Value(ptr) => ptr,
            other => panic!("expected pointer, got {other:?}"),
        };
        core.write_bytes(bytes_ptr, &[9, 8, 7]).unwrap();
        let msg = call("NSMutableData", false, None, data_addr, "length", [0; 6]);
        let _ = foundation_dispatch(&cell, core, "NSMutableData", &msg).unwrap();
        let synced = {
            let mut state = cell.borrow_mut();
            let id = state.foundation_id_of(core, data_addr).unwrap();
            state.foundation.data_value(id).unwrap()
        };
        assert_eq!(synced, vec![9, 8, 7]);

        // NSMutableString appendFormat: with a stack variadic
        // (the calculator's ADD_DIGIT path).
        let mutable_addr = {
            let mut state = cell.borrow_mut();
            let zero = state.foundation.nsstring("0");
            let mutable = state.foundation.copy_object(zero, true).unwrap();
            state.addr_of(core, mutable)
        };
        let format_addr = {
            let mut state = cell.borrow_mut();
            let format = state.foundation.nsstring("%d");
            state.addr_of(core, format)
        };
        let mut msg = call(
            "NSMutableString",
            false,
            None,
            mutable_addr,
            "appendFormat:",
            [format_addr, 0, 0, 0, 0, 0],
        );
        msg.args.stack[0] = 7;
        let _ = foundation_dispatch(&cell, core, "NSMutableString", &msg).unwrap();
        let appended = {
            let mut state = cell.borrow_mut();
            let id = state.foundation_id_of(core, mutable_addr).unwrap();
            state.foundation.string_value(id).unwrap()
        };
        assert_eq!(appended, "07");

        // NSIndexPath getIndexes:range: writes the indexes.
        let path_addr = {
            let mut state = cell.borrow_mut();
            let path = state
                .foundation
                .send_class_message(
                    "NSIndexPath",
                    "indexPathWithIndexes:length:",
                    &[
                        FoundationValue::Int(3),
                        FoundationValue::Int(5),
                        FoundationValue::Int(8),
                    ],
                )
                .unwrap();
            let path_id = match path {
                FoundationValue::Object(id) => id,
                _ => panic!("expected index path"),
            };
            state.addr_of(core, path_id)
        };
        let indexes_buf = core.data_slot(&[0u8; 24]);
        let msg = call(
            "NSIndexPath",
            false,
            None,
            path_addr,
            "getIndexes:range:",
            [indexes_buf, 0, 3, 0, 0, 0],
        );
        let _ = foundation_dispatch(&cell, core, "NSIndexPath", &msg).unwrap();
        let raw = core.read_bytes(indexes_buf, 24).unwrap();
        let indexes: Vec<u64> = raw
            .chunks_exact(8)
            .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        assert_eq!(indexes, vec![3, 5, 8]);
    }

    #[test]
    fn system_image_discovery_finds_framework_dylibs() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/guest-dylib/guest-system");
        let dylib = root.join(
            "System/Library/Frameworks/GuestFoundation.framework/GuestFoundation",
        );
        if !dylib.is_file() {
            // The guest system image is a build artifact of
            // tools/guest-dylib/build-guest-dylib.sh; the
            // probes assert its presence when run for proof.
            return;
        }
        let (images, _) = discover_system_images(&root).expect("discover");
        let guest = images
            .iter()
            .find(|image| {
                image.install_name
                    == "/System/Library/Frameworks/GuestFoundation.framework/GuestFoundation"
            })
            .expect("GuestFoundation discovered");
        assert!(
            guest.slide >= 0x5_0000_0000,
            "system slides sit in the system range: {:#x}",
            guest.slide
        );
        // A missing root discovers nothing instead of failing.
        let (empty, _) = discover_system_images(std::path::Path::new("/nonexistent-guest-system"))
            .expect("empty discovery");
        assert!(empty.is_empty());
    }

    #[test]
    fn dispatch_routes_split_guest_from_host() {
        let mut bridge = DirectBridge::new(
            Box::new(HleDispatcher {
                state: Rc::new(RefCell::new(HleState::new())),
            }),
            Box::new(HleCFns {
                state: Rc::new(RefCell::new(HleState::new())),
            }),
        )
        .expect("bridge");
        let core = &mut bridge.core;
        // Two guest-served sends and one host-served send,
        // plus a failed send that must not count as host work.
        core.log_dispatch("NSString", "length", true);
        core.log_dispatch("NSString", "length", true);
        core.log_dispatch("NSString", "alloc", true);
        core.log_dispatch("NSString", "missing", false);
        core.log_guest_imp("NSString", "length");
        core.log_guest_imp("NSString", "length");
        let (guest, host) = aggregate_dispatch_routes(core);
        assert_eq!(
            guest,
            vec![("NSString".to_string(), "length".to_string(), 2)]
        );
        assert_eq!(host, vec![("NSString".to_string(), "alloc".to_string(), 1)]);
    }
}
