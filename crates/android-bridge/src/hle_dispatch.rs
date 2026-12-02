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
use dyld_compat::{apply_dyld_info_fixups, apply_fixups_to_file};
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
    kind, stub_for_symbol, BridgeCore, CFnHandler, DirectBridge, DirectDispatcher, DirectGate,
    GuestReturn, MsgCall,
};
use uikit::{DispatchArg, DispatchValue, UIKitError, UIKitRuntime};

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
}

struct GroupState {
    count: i64,
    pending_blocks: Vec<u64>,
}

/// Shared runtime state behind the dispatcher and the C-function
/// handler (both hold the same `Rc`).
pub struct HleState {
    uikit: UIKitRuntime,
    foundation: FoundationRuntime,
    app: UIApplication,
    app_delegate_addr: u64,
    app_window_addr: u64,
    root_controller_addr: u64,
    /// Guest view controller address to its UIKit controller
    /// handle: the HLE half of a guest controller.
    guest_controllers: HashMap<u64, u64>,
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
    log_lines: Vec<String>,
    queues: HashMap<i64, u64>,
    groups: HashMap<u64, GroupState>,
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
}

impl HleState {
    fn new() -> Self {
        Self {
            uikit: UIKitRuntime::new(),
            foundation: FoundationRuntime::new(),
            app: UIApplication::new(),
            app_delegate_addr: 0,
            app_window_addr: 0,
            root_controller_addr: 0,
            guest_controllers: HashMap::new(),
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

    fn superclass_of(&self, name: &str) -> Option<String> {
        if name == "NSObject" {
            return None;
        }
        for class in &self.uikit.objc.classes {
            if class.name == name {
                if let Some(superclass) = &class.superclass {
                    return Some(superclass.clone());
                }
            }
        }
        for class in &self.foundation.objc.classes {
            if class.name == name {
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
    fn foundation_id_of(&mut self, core: &mut BridgeCore, addr: u64) -> Option<ObjectId> {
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
    fn nsstring_value_of(&mut self, core: &mut BridgeCore, addr: u64) -> Option<String> {
        if addr == 0 {
            return None;
        }
        if let Some(value) = core.cf_string_value(addr) {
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
    fn object_result(&mut self, core: &mut BridgeCore, id: ObjectId) -> MsgSendResult {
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
}

/// Dispatch one message. The state borrow is taken per chain
/// step and released around guest IMP calls, so guest code
/// that sends messages reenters dispatch safely. Chain order
/// per class: guest IMP (the class's own methods and merged
/// categories), then HLE routing; the NSObject basics run at
/// the NSObject step so guest overrides win.
fn dispatch_call(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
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
        if call.selector == "setRootViewController:" && call.class == "UIWindow" {
            if let Some(result) = set_root_view_controller(cell, core, call)? {
                return Ok(result);
            }
        }
        if call.selector == "makeKeyAndVisible" && call.class == "UIWindow" {
            return make_key_and_visible(cell, core, call);
        }
    }

    let start = call
        .super_class
        .clone()
        .unwrap_or_else(|| call.class.clone());
    let mut class = start;
    loop {
        if let Some((imp, types)) = core
            .guest_imp_in_class(&class, &call.selector, call.is_class_method)
            .map(|m| (m.imp, m.types.clone()))
        {
            return call_guest_imp(core, call, imp, &types);
        }
        let result = try_class(cell, core, &class, call);
        match result {
            Ok(result) => return Ok(result),
            Err(BridgeError::UnknownSelector { .. }) => {
                match core.superclass_name(&class).map(|s| s.to_string()) {
                    Some(superclass) => class = superclass,
                    None => return Err(unknown_selector(&call.class, &call.selector)),
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// The guest address a dispatch result refers to.
fn result_addr(core: &mut BridgeCore, result: &MsgSendResult) -> u64 {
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
    if core.is_guest_class(&call.class) {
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
    let sel = core.intern_selector(&call.selector);
    let ret = core.call_guest_method(imp, call.object_addr, sel, &call.args, call.stret_dest)?;
    Ok(convert_guest_return(core, types, &ret, call.stret_dest))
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
        Some('f') => MsgSendResult::Double(f32::from_bits(ret.v[0] as u32) as f64),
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

/// The UIKit controller handle hosting a guest view
/// controller, created on first use.
fn guest_controller_handle(cell: &Rc<RefCell<HleState>>, addr: u64) -> u64 {
    {
        let state = cell.borrow_mut();
        if let Some(handle) = state.guest_controllers.get(&addr) {
            return *handle;
        }
    }
    let mut state = cell.borrow_mut();
    let handle = match state.uikit.dispatch_class("UIViewController", "alloc", &[]) {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => return 0,
    };
    let _ = state
        .uikit
        .dispatch_value("UIViewController", "init", handle, &[]);
    state.guest_controllers.insert(addr, handle);
    handle
}

/// Drive a guest view controller's view loading: guest
/// loadView IMP when present, a default full-screen view
/// otherwise, then the guest viewDidLoad IMP. Reentrant view
/// access from inside loadView/viewDidLoad returns at once
/// (the loading set guards it).
fn drive_guest_view_load(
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
    let handle = guest_controller_handle(cell, addr);
    let empty = MsgSendArgs {
        ints: [0; 6],
        floats: [0; 8],
        stack: [0; 8],
    };
    if let Some(method) = core.guest_imp(&class, "loadView", false) {
        let imp = method.imp;
        let sel = core.intern_selector("loadView");
        core.call_guest_method(imp, addr, sel, &empty, 0)?;
    }
    {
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
    let handle = guest_controller_handle(cell, arg);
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
    if root != 0 {
        if let Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, .. }) =
            core.resolve_receiver(root)
        {
            for selector in ["viewWillAppear:", "viewDidAppear:"] {
                if let Some(method) = core.guest_imp(&class, selector, false) {
                    let imp = method.imp;
                    let sel = core.intern_selector(selector);
                    let args = MsgSendArgs {
                        ints: [0; 6],
                        floats: [0; 8],
                        stack: [0; 8],
                    };
                    core.call_guest_method(imp, root, sel, &args, 0)?;
                }
            }
        }
    }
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
                    .and_then(|name| core.class_object(name))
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
    let mut class = Some(call.class.clone());
    while let Some(name) = class {
        if core
            .guest_imp_in_class(&name, selector, call.is_class_method)
            .is_some()
        {
            return true;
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
    if core.is_guest_class(class) {
        // Guest IMPs run in the chain walk before this step;
        // no IMP here means the walk continues to the
        // superclass.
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
        let mut state = cell.borrow_mut();
        return uikit_dispatch(&mut state, core, class, call);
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
fn resolve_uikit_handle(state: &mut HleState, core: &BridgeCore, call: &MsgCall) -> u64 {
    if let Some(handle) = state.guest_controllers.get(&call.object_addr) {
        return *handle;
    }
    if is_guest_controller(core, call) {
        if let Ok(DispatchValue::Object(handle)) =
            state.uikit.dispatch_class("UIViewController", "alloc", &[])
        {
            let _ = state
                .uikit
                .dispatch_value("UIViewController", "init", handle, &[]);
            state.guest_controllers.insert(call.object_addr, handle);
            return handle;
        }
    }
    call.object.unwrap_or(0)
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

fn convert_uikit_args(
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

fn uikit_result_class(class: &str, selector: &str, call: &MsgCall) -> String {
    match (class, selector) {
        ("UIButton", "buttonWithType:") => "UIButton".into(),
        ("UIColor", _) => "UIColor".into(),
        ("UIFont", _) => "UIFont".into(),
        ("UIScreen", "mainScreen") => "UIScreen".into(),
        (_, "backgroundColor") => "UIColor".into(),
        (_, "view") => "UIView".into(),
        (_, "rootViewController") => "UIViewController".into(),
        _ => call.class.clone(),
    }
}

fn uikit_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let args = convert_uikit_args(state, core, call);
    let result = if call.is_class_method {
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
            Ok(match value {
                DispatchValue::Void => MsgSendResult::Void,
                DispatchValue::Int(v) => MsgSendResult::Value(v),
                DispatchValue::Double(d) => MsgSendResult::Double(d),
                DispatchValue::Object(0) => MsgSendResult::Value(0),
                DispatchValue::Object(handle) => MsgSendResult::Object {
                    class: uikit_result_class(class, &call.selector, call),
                    handle,
                },
                DispatchValue::Rect(r) => MsgSendResult::Rect(
                    r.origin.x as f64,
                    r.origin.y as f64,
                    r.size.width as f64,
                    r.size.height as f64,
                ),
                DispatchValue::Point(p) => {
                    MsgSendResult::Point(p.x as f64, p.y as f64)
                }
                DispatchValue::Text(t) => {
                    let id = state.foundation.nsstring(&t);
                    state.object_result(core, id)
                }
            })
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
    while *pos < chars.len() && "rnNoORV".contains(chars[*pos]) {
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
        FoundationValue::Double(d) => MsgSendResult::Double(d),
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
            if call.stret_dest != 0 {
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
                    if call.stret_dest != 0 {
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
        "sharedApplication" => Ok(MsgSendResult::Object {
            class: "UIApplication".into(),
            handle: 1,
        }),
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
}

fn c_fn_for_symbol(name: &str) -> Option<u32> {
    Some(match name {
        "_UIApplicationMain" => c_fn::UI_APPLICATION_MAIN,
        "_NSStringFromClass" => c_fn::NS_STRING_FROM_CLASS,
        "_NSClassFromString" => c_fn::NS_CLASS_FROM_STRING,
        "_CGAffineTransformMakeScale" => c_fn::CG_AFFINE_TRANSFORM_MAKE_SCALE,
        "_CGAffineTransformMakeTranslation" => c_fn::CG_AFFINE_TRANSFORM_MAKE_TRANSLATION,
        "_UIAccessibilityIsReduceMotionEnabled" => {
            c_fn::UI_ACCESSIBILITY_IS_REDUCE_MOTION_ENABLED
        }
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
        _ => return None,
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
    let _ = principal;
    let app_addr = core.object_addr_for("UIApplication", 1);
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
        cell.borrow_mut().app.launch();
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
    // Arms that run guest code take the state borrow only in
    // short scopes, never across guest entry.
    match index {
        c_fn::UI_APPLICATION_MAIN => {
            return ui_application_main(cell, core, gate);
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
            let name = core
                .name_from_class_struct(x[0])
                .or_else(|_| {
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
                .and_then(|name| core.class_object(&name))
                .unwrap_or(0);
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE_SCALE => {
            let (sx, sy) = (f64::from_bits(gate.v[0] as u64), f64::from_bits(gate.v[1] as u64));
            write_transform(core, x[8], [sx, 0.0, 0.0, sy, 0.0, 0.0]);
            gate.x[0] = x[8];
        }
        c_fn::CG_AFFINE_TRANSFORM_MAKE_TRANSLATION => {
            let (tx, ty) = (f64::from_bits(gate.v[0] as u64), f64::from_bits(gate.v[1] as u64));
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

/// NSString constant symbols and their values.
fn nsstring_constant(name: &str) -> Option<&'static str> {
    Some(match name {
        "_NSFontAttributeName" => "NSFont",
        "_NSForegroundColorAttributeName" => "NSForegroundColor",
        "_NSBackgroundColorAttributeName" => "NSBackgroundColor",
        "_NSStrokeColorAttributeName" => "NSStrokeColor",
        "_NSStrokeWidthAttributeName" => "NSStrokeWidth",
        "_NSParagraphStyleAttributeName" => "NSParagraphStyle",
        "_NSUnderlineStyleAttributeName" => "NSUnderlineStyle",
        "_NSUnderlineColorAttributeName" => "NSUnderlineColor",
        "_NSStrikethroughStyleAttributeName" => "NSStrikethrough",
        "_NSStrikethroughColorAttributeName" => "NSStrikethroughColor",
        "_NSKernAttributeName" => "NSKern",
        "_NSLigatureAttributeName" => "NSLigature",
        "_NSObliquenessAttributeName" => "NSObliqueness",
        "_NSExpansionAttributeName" => "NSExpansion",
        "_NSShadowAttributeName" => "NSShadow",
        "_NSVerticalGlyphFormAttributeName" => "NSVerticalGlyphForm",
        "_NSAttachmentAttributeName" => "NSAttachment",
        "_NSLinkAttributeName" => "NSLink",
        "_NSBaselineOffsetAttributeName" => "NSBaselineOffset",
        "_NSWritingDirectionAttributeName" => "NSWritingDirection",
        "_NSTextEffectAttributeName" => "NSTextEffect",
        "_NSLocalizedDescriptionKey" => "NSLocalizedDescription",
        "_NSURLSessionDownloadTaskResumeData" => "NSURLSessionDownloadTaskResumeData",
        "_AVAudioSessionCategoryPlayback" => "AVAudioSessionCategoryPlayback",
        "_AVAudioSessionCategoryAmbient" => "AVAudioSessionCategoryAmbient",
        "_AVAudioSessionCategorySoloAmbient" => "AVAudioSessionCategorySoloAmbient",
        "_AVAudioSessionCategoryRecord" => "AVAudioSessionCategoryRecord",
        "_AVAudioSessionCategoryPlayAndRecord" => "AVAudioSessionCategoryPlayAndRecord",
        "_UIApplicationLaunchOptionsURLKey" => "UIApplicationLaunchOptionsURLKey",
        "_UIApplicationLaunchOptionsSourceApplicationKey" => {
            "UIApplicationLaunchOptionsSourceApplicationKey"
        }
        "_UIApplicationLaunchOptionsRemoteNotificationKey" => {
            "UIApplicationLaunchOptionsRemoteNotificationKey"
        }
        "_UIApplicationLaunchOptionsLocalNotificationKey" => {
            "UIApplicationLaunchOptionsLocalNotificationKey"
        }
        "_UIApplicationLaunchOptionsAnnotationKey" => {
            "UIApplicationLaunchOptionsAnnotationKey"
        }
        "_UIApplicationLaunchOptionsOpenInPlaceKey" => {
            "UIApplicationLaunchOptionsOpenInPlaceKey"
        }
        "_UIApplicationLaunchOptionsUserActivityDictionaryKey" => {
            "UIApplicationLaunchOptionsUserActivityDictionaryKey"
        }
        "_UIApplicationLaunchOptionsUserActivityTypeKey" => {
            "UIApplicationLaunchOptionsUserActivityTypeKey"
        }
        "_UIApplicationLaunchOptionsShortcutItemKey" => {
            "UIApplicationLaunchOptionsShortcutItemKey"
        }
        "_NSUserActivityTypeBrowsingWeb" => "NSUserActivityTypeBrowsingWeb",
        "_NSHTTPCookieName" => "Name",
        "_NSHTTPCookieValue" => "Value",
        "_NSHTTPCookiePath" => "Path",
        "_NSHTTPCookieDomain" => "Domain",
        "_NSHTTPCookieExpires" => "Expires",
        _ => return None,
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
        let id = state.foundation.nsstring(value);
        let addr = core.object_addr_for("NSString", id.0);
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
        _ => return None,
    };
    state.data_constants.insert(name.to_string(), slot);
    Some(slot)
}

/// Register every registry class (plus the hand-routed ones) in
/// the bridge class table before binding.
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
    // The full SDK surface: every registry class exists as a
    // placeholder before the guest runs, so class lookups by
    // name (NSClassFromString, Swift runtime metadata) find
    // the whole surface, not only what the binder referenced.
    for (_, name, _) in api_registry::CLASSES {
        names.push(name.to_string());
    }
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
) -> Option<u64> {
    let resolution = if ordinal > 0 {
        let dep = deps.get((ordinal - 1) as usize)?;
        graph.resolve_in(dep, name)
    } else if ordinal == 0 {
        graph.resolve_in(self_name, name)
    } else if ordinal == -2 || ordinal == -3 {
        graph.resolve_flat(name)
    } else {
        return None;
    };
    match resolution {
        GraphResolution::Defined { address, .. } => Some(address),
        GraphResolution::StubAndResolver { stub, .. } => Some(stub),
        GraphResolution::Unresolved { .. } => None,
    }
}

/// Resolve one import: shipped-image definitions first
/// (real guest code), then HLE implementations, then bulk
/// stubs so the app runs as far as its real behavior
/// allows instead of failing to bind.
#[allow(clippy::too_many_arguments)]
fn resolve_import(
    graph: &ExportGraph,
    deps: &[String],
    self_name: &str,
    core: &mut BridgeCore,
    state: &mut HleState,
    bulk_bound: &mut Vec<String>,
    shipped_bound: &mut HashSet<String>,
    name: &str,
    ordinal: i64,
) -> Option<u64> {
    if let Some(address) = graph_resolve(graph, deps, self_name, name, ordinal) {
        shipped_bound.insert(name.to_string());
        return Some(address);
    }
    resolve_hle_symbol(core, state, name).or_else(|| {
        if !bulk_bound.iter().any(|n| n == name) {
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
/// with the shared import resolver. Chained imports carry
/// library ordinals the `apply_fixups_to_file` resolver
/// does not surface, so chained binds resolve flat.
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
    shipped_cell: &RefCell<&mut HashSet<String>>,
) -> Result<(Vec<u8>, usize, Vec<String>), BridgeError> {
    let resolver = |name: &str, ordinal: i64| -> Option<u64> {
        let mut core = core_cell.borrow_mut();
        let mut state = state.borrow_mut();
        let mut bulk = bulk_cell.borrow_mut();
        let mut shipped = shipped_cell.borrow_mut();
        resolve_import(
            graph,
            deps,
            self_name,
            &mut core,
            &mut state,
            &mut bulk,
            &mut shipped,
            name,
            ordinal,
        )
    };
    if image.chained_fixups.is_some() {
        let chained = |name: &str| resolver(name, -2);
        let (patched, applied) = apply_fixups_to_file(image, file, slide, &chained)
            .map_err(|e| BridgeError::Dispatch(format!("chained fixups: {e}")))?;
        Ok((patched, applied.len(), Vec::new()))
    } else {
        let (patched, report) = apply_dyld_info_fixups(image, file, slide, &resolver)
            .map_err(|e| BridgeError::Dispatch(format!("dyld bind: {e}")))?;
        Ok((patched, report.bound_symbols.len(), report.unresolved.clone()))
    }
}

/// Launch a real IPA: bind its imports to HLE stubs, map it at
/// its guest addresses, register its classes, run its
/// initializers, and enter `main` with the direct bridge active.
pub fn launch_real_ipa(ipa: &[u8]) -> Result<RealLaunchReport, BridgeError> {
    Ok(launch_real_ipa_session(ipa)?.report().clone())
}

/// Launch a real IPA and keep the guest app alive: the
/// session renders the guest window and injects touches.
pub fn launch_real_ipa_session(ipa: &[u8]) -> Result<RealAppSession, BridgeError> {
    let parsed = parse_ipa(ipa).map_err(|e| BridgeError::Dispatch(format!("ipa: {e}")))?;
    let image = &parsed.executable_parsed;
    let file = &parsed.executable;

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

    // Shipped images (embedded frameworks and dylibs): the
    // export graph resolves imports against their real
    // definitions before HLE and bulk stubs, the way dyld
    // binds the bundle's own code first.
    let (shipped_images, shipped_skipped_images) =
        discover_shipped_images(ipa, &parsed.app_dir)?;
    let mut graph = ExportGraph::new();
    for shipped in &shipped_images {
        let exports = ImageExports::from_image(&shipped.file, &shipped.image, shipped.slide)
            .map_err(|e| {
                BridgeError::Dispatch(format!("exports {}: {e}", shipped.install_name))
            })?;
        graph.add_image(&shipped.install_name, exports);
    }
    let mut bulk_bound_symbols: Vec<String> = Vec::new();
    let mut shipped_bound: HashSet<String> = HashSet::new();
    let mut shipped_reals: Vec<macho_loader::RealImage> = Vec::new();
    for shipped in &shipped_images {
        let deps: Vec<String> = shipped
            .image
            .dependencies
            .iter()
            .map(|dep| dep.name.clone())
            .collect();
        let (patched, _, _) = {
            let core_cell = RefCell::new(&mut bridge.core);
            let bulk_cell = RefCell::new(&mut bulk_bound_symbols);
            let shipped_cell = RefCell::new(&mut shipped_bound);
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
                &shipped_cell,
            )?
        };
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
        }
        shipped_reals.push(real);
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
    for slide in [0u64, 0x1000_0000, 0x2000_0000, 0x4000_0000] {
        let (patched, bound, unresolved) = {
            let core_cell = RefCell::new(&mut bridge.core);
            let bulk_cell = RefCell::new(&mut bulk_bound_symbols);
            let shipped_cell = RefCell::new(&mut shipped_bound);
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
                &shipped_cell,
            )?
        };
        let mut loader = MachOLoader::with_slide(slide)
            .map_err(|e| BridgeError::Dispatch(format!("loader: {e}")))?;
        let loaded = loader
            .map_image(image, &patched)
            .map_err(|e| BridgeError::Dispatch(format!("map_image: {e}")))?;
        match materialize_fixed(&loaded, &loader.memory) {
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
    for segment in &real.segments {
        bridge
            .core
            .add_range(segment.guest_addr, segment.guest_addr, segment.len as u64);
    }
    // Guest classes from every image, dependencies first,
    // so a framework superclass is realized before the main
    // executable's subclasses.
    let mut categories_merged = 0usize;
    for shipped in &shipped_images {
        bridge
            .core
            .register_guest_classes(&shipped.image, shipped.slide)?;
        categories_merged += bridge
            .core
            .register_guest_categories(&shipped.image, shipped.slide)?;
    }
    bridge.core.register_guest_classes(image, slide)?;
    categories_merged += bridge.core.register_guest_categories(image, slide)?;

    let mut category_count = 0usize;
    let mut initializers: Vec<u64> = Vec::new();
    let collect_image_facts = |core: &BridgeCore,
                                   img: &macho_parser::MachOImage,
                                   img_slide: u64,
                                   category_count: &mut usize,
                                   initializers: &mut Vec<u64>| {
        for segment in &img.segments {
            for section in &segment.sections {
                if section.name == "__objc_catlist" {
                    *category_count += (section.size / 8) as usize;
                }
                if section.name == "__mod_init_func" {
                    for i in 0..section.size / 8 {
                        if let Ok(addr) = core.read_u64(section.addr + img_slide + i * 8) {
                            initializers.push(addr);
                        }
                    }
                }
            }
        }
    };
    for shipped in &shipped_images {
        collect_image_facts(
            &bridge.core,
            &shipped.image,
            shipped.slide,
            &mut category_count,
            &mut initializers,
        );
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
    let (shim, _ret) = bridge.core.entry_shim(entry);
    entry_state.pc = shim;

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
    let window_handle = if state_ref.app_window_addr != 0 {
        bridge
            .core
            .lookup_object(state_ref.app_window_addr)
            .map(|(_, handle)| handle)
            .unwrap_or(0)
    } else {
        0
    };
    let guest_window_present = window_handle != 0
        && state_ref.root_controller_addr != 0
        && matches!(
            bridge.core.resolve_receiver(state_ref.root_controller_addr),
            Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { .. })
        );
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
        shipped_images: shipped_images
            .iter()
            .map(|shipped| shipped.install_name.clone())
            .collect(),
        shipped_bound_symbols: {
            let mut bound: Vec<String> = shipped_bound.into_iter().collect();
            bound.sort();
            bound
        },
        shipped_skipped_images,
    };
    drop(state_ref);
    Ok(RealAppSession {
        bridge,
        state,
        _stack: stack,
        _image: real,
        _shipped_images: shipped_reals,
        window_handle,
        window_is_guest: guest_window_present,
        touch: crate::touch::TouchInjector::new(),
        guest_presses: 0,
        report,
    })
}

/// Deliver every TouchUpInside action in `fired`; returns
/// whether at least one reached a handler.
fn deliver_fired_actions(
    state: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    fired: &[uikit::FiredAction],
) -> Result<bool, String> {
    let mut delivered = false;
    for action in fired {
        if action.events & TOUCH_UP_INSIDE == 0 {
            continue;
        }
        if deliver_fired_action(state, core, action)? {
            delivered = true;
        }
    }
    Ok(delivered)
}

/// Deliver one fired target/action: send the action selector
/// to the target with the button as sender, through the same
/// dispatch chain a guest send takes, so a guest target runs
/// its guest IMP. Returns false when the target is nil
/// (responder-chain search is not implemented),
/// unresolvable, or does not implement the action; the miss
/// is recorded in the bridge's unknown-dispatch census and
/// never counts as a press.
fn deliver_fired_action(
    state: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    action: &uikit::FiredAction,
) -> Result<bool, String> {
    let target = action.target;
    if target == 0 {
        return Ok(false);
    }
    let (class, object, is_class_method) = match core.resolve_receiver(target) {
        Ok(objc_runtime::direct::ResolvedReceiver::GuestObject { class, addr }) => {
            (class, Some(addr), false)
        }
        Ok(objc_runtime::direct::ResolvedReceiver::Object { class, handle, .. }) => {
            (class, Some(handle), false)
        }
        Ok(objc_runtime::direct::ResolvedReceiver::Class { name, .. }) => (name, None, true),
        Ok(objc_runtime::direct::ResolvedReceiver::CFString { .. }) => {
            ("NSString".to_string(), None, false)
        }
        Err(_) => return Ok(false),
    };
    let sender = core.object_addr_for("UIButton", action.button.0 as u64);
    let call = MsgCall {
        class,
        is_class_method,
        object,
        object_addr: target,
        selector: action.action.clone(),
        args: MsgSendArgs {
            ints: [sender, 0, 0, 0, 0, 0],
            floats: [0; 8],
            stack: [0; 8],
        },
        super_class: None,
        stret_dest: 0,
    };
    match dispatch_call(state, core, &call) {
        Ok(_) => Ok(true),
        Err(BridgeError::UnknownSelector { class, selector }) => {
            core.unknown_dispatches.push((class, selector));
            Ok(false)
        }
        Err(BridgeError::UnknownClass(name)) => {
            core.unknown_dispatches.push((name, call.selector.clone()));
            Ok(false)
        }
        Err(e) => Err(e.to_string()),
    }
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

/// A launched real app, kept alive for rendering and touch.
pub struct RealAppSession {
    bridge: DirectBridge,
    state: Rc<RefCell<HleState>>,
    _stack: RealMapping,
    _image: macho_loader::RealImage,
    /// Materialized shipped images; kept so their mappings
    /// outlive the session.
    _shipped_images: Vec<macho_loader::RealImage>,
    window_handle: u64,
    window_is_guest: bool,
    touch: crate::touch::TouchInjector,
    /// Presses whose target/action reached a handler. Only
    /// real deliveries count; a hit-test press with no
    /// deliverable action does not.
    guest_presses: u64,
    report: RealLaunchReport,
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
    pub fn render_frame(&mut self, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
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
        let _guard = self.bridge.activate();
        let state = self.state.borrow();
        let frame = state
            .uikit
            .render_window_to_rgba(
                uikit::WindowId(self.window_handle as u32),
                render_w as usize,
                render_h as usize,
            )
            .ok()?;
        let mut canvas = vec![0u8; (width * height * 4) as usize];
        for pixel in canvas.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let offset_x = (width - render_w) / 2;
        let offset_y = (height - render_h) / 2;
        for y in 0..render_h {
            let src = (y * render_w * 4) as usize;
            let dst = (((offset_y + y) * width + offset_x) * 4) as usize;
            canvas[dst..dst + (render_w * 4) as usize]
                .copy_from_slice(&frame.rgba[src..src + (render_w * 4) as usize]);
        }
        Some((width, height, canvas))
    }

    /// Render the guest window to a PNG at its native aspect.
    pub fn render_png(&mut self, width: u32, height: u32, path: &str) -> Result<(), String> {
        let _guard = self.bridge.activate();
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
        let (pressed, fired) = {
            let mut state = self.state.borrow_mut();
            let pressed = self
                .touch
                .inject(
                    &mut state.uikit,
                    uikit::WindowId(self.window_handle as u32),
                    phase,
                    x,
                    y,
                )
                .map_err(|e| e.to_string())?;
            let fired = if pressed {
                state.uikit.take_fired_actions()
            } else {
                Vec::new()
            };
            (pressed, fired)
        };
        if !pressed {
            return Ok(false);
        }
        // Deliver the press's actions; a handler that presses
        // another control fires new actions, delivered in the
        // same touch. The round bound keeps cyclic targets
        // from spinning.
        let mut delivered = false;
        let mut queue = fired;
        for _round in 0..16 {
            if queue.is_empty() {
                break;
            }
            if deliver_fired_actions(&self.state, &mut self.bridge.core, &queue)? {
                delivered = true;
            }
            queue = self.state.borrow_mut().uikit.take_fired_actions();
        }
        if delivered {
            self.guest_presses += 1;
        }
        Ok(delivered)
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
        self.bridge.core.dispatch_log.len()
    }

    /// Selectors no class implemented, live.
    pub fn unknown_dispatches(&self) -> Vec<(String, String)> {
        self.bridge.core.unknown_dispatches.clone()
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
        let Ok(root) = state.uikit.root_view(uikit::WindowId(self.window_handle as u32)) else {
            return rects;
        };
        let mut stack = vec![(root, 0.0f32, 0.0f32)];
        while let Some((id, ox, oy)) = stack.pop() {
            let Ok(view) = state.uikit.view(id) else {
                continue;
            };
            let (x, y) = if id == root {
                (0.0, 0.0)
            } else {
                (ox + view.frame.x(), oy + view.frame.y())
            };
            if let Some(button) = state.uikit.buttons.get(&id) {
                rects.push((
                    x,
                    y,
                    view.frame.width(),
                    view.frame.height(),
                    button.title.clone(),
                ));
            }
            for sub in &view.subviews {
                stack.push((*sub, x, y));
            }
        }
        rects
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
        // Other control events do not deliver on a touch press.
        let delivered = deliver_fired_actions(
            &cell,
            &mut bridge.core,
            &[fired(target_addr, "press", 1 << 0)],
        )
        .unwrap();
        assert!(!delivered, "touch-down event filtered out");
        assert_eq!(cell.borrow().uikit.buttons[&target_button].tap_count, 1);
        // Nil and unresolvable targets deliver nothing.
        for target in [0, 0xdead_beef] {
            let delivered = deliver_fired_actions(
                &cell,
                &mut bridge.core,
                &[fired(target, "press", TOUCH_UP_INSIDE)],
            )
            .unwrap();
            assert!(!delivered, "target {target:#x} delivers nothing");
        }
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

        bridge.core.dispatch_log.push((
            "AVPlayer".to_string(),
            "play".to_string(),
            false,
        ));
        bridge.core.dispatch_log.push((
            "AVPlayer".to_string(),
            "play".to_string(),
            false,
        ));
        bridge.core.dispatch_log.push((
            "UILabel".to_string(),
            "setText:".to_string(),
            true,
        ));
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
}
