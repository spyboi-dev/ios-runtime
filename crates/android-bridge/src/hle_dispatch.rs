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
use macho_loader::{materialize_fixed, ImageLoader, MachOLoader};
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
}

enum DefaultValue {
    String(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    Object(u64),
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
    defaults: HashMap<String, DefaultValue>,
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
            defaults: HashMap::new(),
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
            Some(ObjectId(handle))
        } else {
            None
        }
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

    /// Guest address of a Foundation object result.
    fn object_result(&mut self, core: &mut BridgeCore, id: ObjectId) -> MsgSendResult {
        let class = self
            .foundation
            .object_class_name(id)
            .unwrap_or("NSObject")
            .to_string();
        let _ = core;
        MsgSendResult::Object {
            class,
            handle: id.0,
        }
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
        let result = {
            let mut state = cell.borrow_mut();
            try_class(cell, &mut state, core, &class, call)
        };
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
        "UIApplication" => Ok(state.object_result(core, foundation::ObjectId(1))),
        "NSUserDefaults" => Ok(state.object_result(core, foundation::ObjectId(1))),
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
        let state = cell.borrow();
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
        let state = cell.borrow();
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
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    if !BASICS.contains(&selector) {
        return Err(unknown_selector(&call.class, selector));
    }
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
                let text = format!("<{}: 0x{:x}>", call.class, call.object_addr);
                let id = state.foundation.nsstring(&text);
                Ok(state.object_result(core, id))
            }
            "hash" => Ok(MsgSendResult::Value(call.object_addr)),
            "isEqual:" => Ok(MsgSendResult::Value(u64::from(
                call.args.ints[0] == call.object_addr,
            ))),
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
                dispatch_call(cell, core, &inner)
            }
            _ => Err(unknown_selector(&call.class, selector)),
        }
    })()
}

fn foundation_alloc(state: &mut HleState, class: &str) -> ObjectId {
    match class {
        "NSString" => state.foundation.nsstring(""),
        "NSMutableString" => state.foundation.nsmutable_string(),
        "NSNumber" => state.foundation.nsnumber_int(0),
        "NSArray" => state.foundation.nsarray(&[]),
        "NSMutableArray" => state.foundation.nsmutable_array(),
        "NSDictionary" => state.foundation.nsdictionary(&[]).unwrap_or(ObjectId(0)),
        "NSDate" => state.foundation.nsdate(0.0),
        "NSURL" => state.foundation.nsurl(""),
        _ => state.foundation.nsstring(""),
    }
}

fn copy_object(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
    mutable: bool,
) -> Result<MsgSendResult, BridgeError> {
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
    state: &mut HleState,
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
    // would shadow `class`, `init`, and the rest.
    if class == "NSObject" {
        return basics(cell, state, core, call);
    }
    if state.is_uikit_class(class) {
        return uikit_dispatch(state, core, class, call);
    }
    if state.is_foundation_class(class) {
        return foundation_dispatch(state, core, class, call);
    }
    match class {
        "UIApplication" => application_dispatch(state, core, call),
        "UIResponder" => responder_dispatch(call),
        "NSUserDefaults" => defaults_dispatch(state, core, call),
        "NSValue" => Err(unknown_selector(&call.class, &call.selector)),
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

fn convert_foundation_args(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Vec<FoundationValue> {
    let ints = &call.args.ints;
    let object = |state: &mut HleState, core: &mut BridgeCore, addr: u64| {
        match state.foundation_id_of(core, addr) {
            Some(id) => FoundationValue::Object(id),
            None => FoundationValue::String(
                state.nsstring_value_of(core, addr).unwrap_or_default(),
            ),
        }
    };
    match call.selector.as_str() {
        "stringWithFormat:" | "appendFormat:" | "initWithFormat:" => {
            let fmt = state
                .nsstring_value_of(core, ints[0])
                .unwrap_or_default();
            let fmt_id = state.foundation.nsstring(&fmt);
            let mut args = vec![FoundationValue::Object(fmt_id)];
            args.extend(parse_format_args(core, state, &fmt, &call.args.stack));
            args
        }
        "replaceCharactersInRange:withString:" => vec![
            FoundationValue::Range {
                location: ints[0],
                length: ints[1],
            },
            object(state, core, ints[2]),
        ],
        "characterAtIndex:" | "objectAtIndex:" | "removeObjectAtIndex:" => {
            vec![FoundationValue::Int(ints[0] as i64)]
        }
        "numberWithDouble:" | "initWithDouble:" | "numberWithFloat:" | "initWithFloat:"
        | "dateWithTimeIntervalSince1970:" => {
            vec![FoundationValue::Double(call.args.double(0))]
        }
        "numberWithInt:" | "numberWithLong:" | "numberWithInteger:" | "initWithInt:" => {
            vec![FoundationValue::Int(ints[0] as i64)]
        }
        "numberWithBool:" | "initWithBool:" => {
            vec![FoundationValue::Bool(ints[0] != 0)]
        }
        _ => {
            let count = call.selector.matches(':').count();
            let mut args = Vec::new();
            for i in 0..count.min(6) {
                args.push(object(state, core, ints[i]));
            }
            args
        }
    }
}

fn foundation_result(
    state: &mut HleState,
    core: &mut BridgeCore,
    value: FoundationValue,
) -> MsgSendResult {
    match value {
        FoundationValue::Int(v) => MsgSendResult::Value(v as u64),
        FoundationValue::Double(d) => MsgSendResult::Double(d),
        FoundationValue::Bool(b) => MsgSendResult::Value(u64::from(b)),
        FoundationValue::String(s) => {
            let id = state.foundation.nsstring(&s);
            state.object_result(core, id)
        }
        FoundationValue::Object(id) => state.object_result(core, id),
        FoundationValue::Range { location, length } => MsgSendResult::Pair(location, length),
        FoundationValue::Null => MsgSendResult::Value(0),
    }
}

fn foundation_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let selector = call.selector.as_str();
    let ints = &call.args.ints;
    // Dispatcher-level extras the foundation registry lacks.
    match (class, selector) {
        ("NSString", "stringWithString:") | ("NSString", "initWithString:")
        | ("NSMutableString", "initWithString:") => {
            let value = state
                .nsstring_value_of(core, ints[0])
                .unwrap_or_default();
            let id = if class == "NSMutableString" {
                state.foundation.nsmutable_string_with(&value)
            } else {
                state.foundation.nsstring(&value)
            };
            return Ok(state.object_result(core, id));
        }
        ("NSString", "initWithFormat:") | ("NSMutableString", "initWithFormat:") => {
            let fmt = state
                .nsstring_value_of(core, ints[0])
                .unwrap_or_default();
            let values = parse_format_args(core, state, &fmt, &call.args.stack);
            let text = state
                .foundation
                .format_string(&fmt, &values)
                .map_err(|e| BridgeError::Dispatch(format!("format: {e}")))?;
            let id = if class == "NSMutableString" {
                state.foundation.nsmutable_string_with(&text)
            } else {
                state.foundation.nsstring(&text)
            };
            return Ok(state.object_result(core, id));
        }
        ("NSString", "UTF8String") | ("NSMutableString", "UTF8String") => {
            let id = state
                .foundation_id_of(core, call.object_addr)
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            return Ok(MsgSendResult::Value(state.cstr_addr(core, id)));
        }
        ("NSString", "doubleValue") | ("NSString", "floatValue") => {
            let id = state
                .foundation_id_of(core, call.object_addr)
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            let value = state.foundation.nsstring_double_value(id).unwrap_or(0.0);
            return Ok(MsgSendResult::Double(value));
        }
        ("NSString", "intValue") | ("NSString", "integerValue") => {
            let value = state
                .nsstring_value_of(core, call.object_addr)
                .unwrap_or_default();
            let parsed: i64 = value.trim().parse().unwrap_or(0);
            return Ok(MsgSendResult::Value(parsed as u64));
        }
        ("NSString", "boolValue") => {
            let value = state
                .nsstring_value_of(core, call.object_addr)
                .unwrap_or_default();
            let truthy = value.starts_with(['y', 'Y', 't', 'T', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
            return Ok(MsgSendResult::Value(u64::from(truthy)));
        }
        ("NSNumber", "numberWithInt:") | ("NSNumber", "numberWithLong:")
        | ("NSNumber", "numberWithInteger:") | ("NSNumber", "initWithInt:") => {
            let id = state.foundation.nsnumber_int(ints[0] as i64);
            return Ok(state.object_result(core, id));
        }
        ("NSNumber", "numberWithBool:") | ("NSNumber", "initWithBool:") => {
            let id = state.foundation.nsnumber_bool(ints[0] != 0);
            return Ok(state.object_result(core, id));
        }
        ("NSNumber", "numberWithFloat:") | ("NSNumber", "initWithFloat:")
        | ("NSNumber", "initWithDouble:") => {
            let id = state.foundation.nsnumber_double(call.args.double(0));
            return Ok(state.object_result(core, id));
        }
        ("NSNumber", "integerValue") => {
            let id = state
                .foundation_id_of(core, call.object_addr)
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            let value = state.foundation.nsnumber_int_value(id).unwrap_or(0);
            return Ok(MsgSendResult::Value(value as u64));
        }
        ("NSNumber", "floatValue") => {
            let id = state
                .foundation_id_of(core, call.object_addr)
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            let value = state.foundation.nsnumber_double_value(id).unwrap_or(0.0);
            return Ok(MsgSendResult::Double(value));
        }
        ("NSArray", "array") => {
            let id = state.foundation.nsarray(&[]);
            return Ok(state.object_result(core, id));
        }
        ("NSArray", "arrayWithObject:") => {
            let item = state
                .foundation_id_of(core, ints[0])
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            let id = state.foundation.nsarray(&[item]);
            return Ok(state.object_result(core, id));
        }
        ("NSArray", "arrayWithObjects:") | ("NSArray", "initWithObjects:") => {
            let mut items = Vec::new();
            let mut addrs: Vec<u64> = ints.to_vec();
            addrs.extend_from_slice(&call.args.stack);
            for addr in addrs {
                if addr == 0 {
                    break;
                }
                if let Some(id) = state.foundation_id_of(core, addr) {
                    items.push(id);
                }
            }
            let id = state.foundation.nsarray(&items);
            return Ok(state.object_result(core, id));
        }
        ("NSMutableArray", "array") => {
            let id = state.foundation.nsmutable_array();
            return Ok(state.object_result(core, id));
        }
        ("NSDictionary", "dictionary") => {
            let id = state
                .foundation
                .nsdictionary(&[])
                .map_err(|e| BridgeError::Dispatch(format!("dictionary: {e}")))?;
            return Ok(state.object_result(core, id));
        }
        ("NSDate", "date") => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let id = state.foundation.nsdate(now);
            return Ok(state.object_result(core, id));
        }
        ("NSDate", "dateWithTimeIntervalSince1970:") => {
            let id = state.foundation.nsdate(call.args.double(0));
            return Ok(state.object_result(core, id));
        }
        ("NSDate", "timeIntervalSince1970") => {
            let id = state
                .foundation_id_of(core, call.object_addr)
                .ok_or_else(|| unknown_selector(&call.class, selector))?;
            let value = state.foundation.nsdate_interval(id).unwrap_or(0.0);
            return Ok(MsgSendResult::Double(value));
        }
        ("NSURL", "URLWithString:") => {
            let value = state
                .nsstring_value_of(core, ints[0])
                .unwrap_or_default();
            let id = state.foundation.nsurl(&value);
            return Ok(state.object_result(core, id));
        }
        _ => {}
    }

    let args = convert_foundation_args(state, core, call);
    let result = if call.is_class_method {
        state.foundation.send_class_message(class, selector, &args)
    } else {
        let id = state
            .foundation_id_of(core, call.object_addr)
            .ok_or_else(|| unknown_selector(&call.class, selector))?;
        state.foundation.send_message(class, selector, id, &args)
    };
    match result {
        Ok(value) => {
            // An init-family message on a guest object returns
            // the guest object itself.
            if is_init_selector(selector) && is_guest_receiver(core, call) {
                return Ok(MsgSendResult::Value(call.object_addr));
            }
            Ok(foundation_result(state, core, value))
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

fn defaults_dispatch(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    let ints = &call.args.ints;
    let key = |state: &mut HleState, core: &mut BridgeCore, addr: u64| {
        state.nsstring_value_of(core, addr).unwrap_or_default()
    };
    match call.selector.as_str() {
        "standardUserDefaults" => Ok(MsgSendResult::Object {
            class: "NSUserDefaults".into(),
            handle: 1,
        }),
        "objectForKey:" => {
            let k = key(state, core, ints[0]);
            match state.defaults.get(&k) {
                Some(DefaultValue::Object(addr)) => Ok(MsgSendResult::Value(*addr)),
                Some(DefaultValue::String(s)) => {
                    let id = state.foundation.nsstring(s);
                    Ok(state.object_result(core, id))
                }
                Some(DefaultValue::Int(v)) => {
                    let id = state.foundation.nsnumber_int(*v);
                    Ok(state.object_result(core, id))
                }
                Some(DefaultValue::Double(v)) => {
                    let id = state.foundation.nsnumber_double(*v);
                    Ok(state.object_result(core, id))
                }
                Some(DefaultValue::Bool(v)) => {
                    let id = state.foundation.nsnumber_bool(*v);
                    Ok(state.object_result(core, id))
                }
                None => Ok(MsgSendResult::Value(0)),
            }
        }
        "stringForKey:" => {
            let k = key(state, core, ints[0]);
            match state.defaults.get(&k) {
                Some(DefaultValue::String(s)) => {
                    let id = state.foundation.nsstring(s);
                    Ok(state.object_result(core, id))
                }
                Some(DefaultValue::Object(addr)) => Ok(MsgSendResult::Value(*addr)),
                _ => Ok(MsgSendResult::Value(0)),
            }
        }
        "integerForKey:" => {
            let k = key(state, core, ints[0]);
            let value = match state.defaults.get(&k) {
                Some(DefaultValue::Int(v)) => *v,
                Some(DefaultValue::Double(v)) => *v as i64,
                Some(DefaultValue::Bool(v)) => i64::from(*v),
                _ => 0,
            };
            Ok(MsgSendResult::Value(value as u64))
        }
        "boolForKey:" => {
            let k = key(state, core, ints[0]);
            let value = matches!(state.defaults.get(&k), Some(DefaultValue::Bool(true)));
            Ok(MsgSendResult::Value(u64::from(value)))
        }
        "doubleForKey:" => {
            let k = key(state, core, ints[0]);
            let value = match state.defaults.get(&k) {
                Some(DefaultValue::Double(v)) => *v,
                Some(DefaultValue::Int(v)) => *v as f64,
                _ => 0.0,
            };
            Ok(MsgSendResult::Double(value))
        }
        "setObject:forKey:" => {
            let k = key(state, core, ints[1]);
            if let Some(value) = state.nsstring_value_of(core, ints[0]) {
                state.defaults.insert(k, DefaultValue::String(value));
            } else {
                core.retain(ints[0]);
                state.defaults.insert(k, DefaultValue::Object(ints[0]));
            }
            Ok(MsgSendResult::Void)
        }
        "setInteger:forKey:" => {
            let k = key(state, core, ints[1]);
            state.defaults.insert(k, DefaultValue::Int(ints[0] as i64));
            Ok(MsgSendResult::Void)
        }
        "setBool:forKey:" => {
            let k = key(state, core, ints[1]);
            state
                .defaults
                .insert(k, DefaultValue::Bool(ints[0] != 0));
            Ok(MsgSendResult::Void)
        }
        "setDouble:forKey:" => {
            let k = key(state, core, ints[1]);
            state
                .defaults
                .insert(k, DefaultValue::Double(call.args.double(0)));
            Ok(MsgSendResult::Void)
        }
        "removeObjectForKey:" => {
            let k = key(state, core, ints[0]);
            state.defaults.remove(&k);
            Ok(MsgSendResult::Void)
        }
        "synchronize" => Ok(MsgSendResult::Value(1)),
        _ => Err(unknown_selector(&call.class, &call.selector)),
    }
}

/// C-function stub indices (kind::C_FN).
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

    // Bind, then map at guest addresses; retry with the next
    // slide when MAP_FIXED_NOREPLACE finds an address taken.
    let mut bound_symbols = 0usize;
    let mut unresolved_symbols: Vec<String> = Vec::new();
    let mut bulk_bound_symbols: Vec<String> = Vec::new();
    let mut chosen: Option<(u64, macho_loader::RealImage)> = None;
    for slide in [0u64, 0x1000_0000, 0x2000_0000, 0x4000_0000] {
        let (patched, bound, unresolved) = {
            let core_cell = RefCell::new(&mut bridge.core);
            let bulk_cell = RefCell::new(&mut bulk_bound_symbols);
            let resolver = |name: &str, _ordinal: i64| -> Option<u64> {
                let mut core = core_cell.borrow_mut();
                let mut state = state.borrow_mut();
                // Bulk fallback: an import with no
                // implementation binds to a trap stub that
                // records the hit and returns zero, so the
                // app runs as far as its real behavior allows
                // instead of failing to bind.
                resolve_hle_symbol(&mut core, &mut state, name).or_else(|| {
                    let mut bulk = bulk_cell.borrow_mut();
                    if !bulk.iter().any(|n| n == name) {
                        bulk.push(name.to_string());
                    }
                    // The registry says what the symbol is: a
                    // data constant binds to a zeroed slot so
                    // guest reads see a nil/empty value; a
                    // function (or an unknown name) binds to a
                    // recording trap stub.
                    match api_registry::symbol_kind(name) {
                        Some(api_registry::ApiKind::Constant) => {
                            Some(core.bulk_data_addr(name))
                        }
                        _ => Some(core.bulk_stub_addr(name)),
                    }
                })
            };
            if image.chained_fixups.is_some() {
                let chained = |name: &str| resolver(name, 0);
                let (patched, applied) = apply_fixups_to_file(image, file, slide, &chained)
                    .map_err(|e| BridgeError::Dispatch(format!("chained fixups: {e}")))?;
                (patched, applied.len(), Vec::new())
            } else {
                let (patched, report) = apply_dyld_info_fixups(image, file, slide, &resolver)
                    .map_err(|e| BridgeError::Dispatch(format!("dyld bind: {e}")))?;
                (patched, report.bound_symbols.len(), report.unresolved.clone())
            }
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
    bridge.core.register_guest_classes(image, slide)?;
    let categories_merged = bridge.core.register_guest_categories(image, slide)?;

    let mut category_count = 0usize;
    let mut initializers: Vec<u64> = Vec::new();
    for segment in &image.segments {
        for section in &segment.sections {
            if section.name == "__objc_catlist" {
                category_count = (section.size / 8) as usize;
            }
            if section.name == "__mod_init_func" {
                for i in 0..section.size / 8 {
                    if let Ok(addr) = bridge.core.read_u64(section.addr + slide + i * 8) {
                        initializers.push(addr);
                    }
                }
            }
        }
    }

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
    };
    drop(state_ref);
    Ok(RealAppSession {
        bridge,
        state,
        _stack: stack,
        _image: real,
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
}
