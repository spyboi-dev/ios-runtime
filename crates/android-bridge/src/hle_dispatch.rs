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
//! R1 scope: guest `main` reaches `UIApplicationMain` with the
//! delegate class name recorded and the app-environment launch
//! sequence run host-side. Guest delegate instantiation and guest
//! IMP execution are R2; selectors on guest classes beyond the
//! NSObject basics return typed unknown-selector errors that the
//! launch report lists.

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
use objc_runtime::bridge::{BridgeError, MsgSendResult};
use objc_runtime::direct::{
    kind, stub_for_symbol, BridgeCore, CFnHandler, DirectBridge, DirectDispatcher, DirectGate,
    MsgCall,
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
        let mut state = self.state.borrow_mut();
        dispatch_call(&mut state, core, call)
    }

    fn dealloc(&mut self, _core: &mut BridgeCore, _class: &str, _handle: u64) {
        // Host objects stay in their runtime maps; the bridge
        // mapping is already dropped. Removing views from the
        // hierarchy on dealloc is R2 work.
    }
}

fn dispatch_call(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    if let Some(result) = basics(state, core, call) {
        return result;
    }
    let start = call
        .super_class
        .clone()
        .unwrap_or_else(|| call.class.clone());
    let mut class = start;
    loop {
        match try_class(state, core, &class, call) {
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

fn basics(
    state: &mut HleState,
    core: &mut BridgeCore,
    call: &MsgCall,
) -> Option<Result<MsgSendResult, BridgeError>> {
    let selector = call.selector.as_str();
    if !BASICS.contains(&selector) {
        return None;
    }
    let result = (|| -> Result<MsgSendResult, BridgeError> {
        match selector {
            "class" => Ok(MsgSendResult::Value(
                core.class_object(&call.class).unwrap_or(call.object_addr),
            )),
            "superclass" => Ok(MsgSendResult::Value(
                core.superclass_name(&call.class)
                    .and_then(|name| core.class_object(name))
                    .unwrap_or(0),
            )),
            "alloc" => {
                if !call.is_class_method {
                    return Err(unknown_selector(&call.class, selector));
                }
                if core.is_guest_class(&call.class) {
                    return Ok(MsgSendResult::Value(core.alloc_guest_object(&call.class)?));
                }
                if state.is_uikit_class(&call.class) {
                    // UIKit routing owns alloc (dispatch_class).
                    return Err(unknown_selector(&call.class, selector));
                }
                if state.is_foundation_class(&call.class) {
                    let id = foundation_alloc(state, &call.class);
                    return Ok(state.object_result(core, id));
                }
                match call.class.as_str() {
                    "UIApplication" => Ok(MsgSendResult::Object {
                        class: "UIApplication".into(),
                        handle: 1,
                    }),
                    "NSUserDefaults" => Ok(MsgSendResult::Object {
                        class: "NSUserDefaults".into(),
                        handle: 1,
                    }),
                    "UIResponder" => {
                        let handle = state.next_generic_handle;
                        state.next_generic_handle += 1;
                        Ok(MsgSendResult::Object {
                            class: "UIResponder".into(),
                            handle,
                        })
                    }
                    // Placeholder classes allocate a generic
                    // object: identity and init chains work,
                    // unimplemented selectors return zero and
                    // are counted in the census. Returning nil
                    // here would silently drop every later
                    // message instead of letting the app run.
                    _ => {
                        let handle = state.next_generic_handle;
                        state.next_generic_handle += 1;
                        Ok(MsgSendResult::Object {
                            class: call.class.clone(),
                            handle,
                        })
                    }
                }
            }
            "new" => {
                if !call.is_class_method {
                    return Err(unknown_selector(&call.class, selector));
                }
                let alloc_call = MsgCall {
                    class: call.class.clone(),
                    is_class_method: true,
                    object: None,
                    object_addr: call.object_addr,
                    selector: "alloc".to_string(),
                    args: call.args.clone(),
                    super_class: None,
                };
                let allocated = dispatch_call(state, core, &alloc_call)?;
                let addr = match &allocated {
                    MsgSendResult::Value(v) => *v,
                    MsgSendResult::Object { class, handle } => {
                        core.object_addr_for(class, *handle)
                    }
                    _ => 0,
                };
                if addr == 0 {
                    return Ok(MsgSendResult::Value(0));
                }
                let init_call = MsgCall {
                    class: call.class.clone(),
                    is_class_method: false,
                    object: match &allocated {
                        MsgSendResult::Object { handle, .. } => Some(*handle),
                        _ => Some(addr),
                    },
                    object_addr: addr,
                    selector: "init".to_string(),
                    args: call.args.clone(),
                    super_class: None,
                };
                dispatch_call(state, core, &init_call)
            }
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
                };
                dispatch_call(state, core, &inner)
            }
            _ => Err(unknown_selector(&call.class, selector)),
        }
    })();
    match result {
        // UIKit alloc falls through to UIKit routing.
        Err(BridgeError::UnknownSelector { .. })
            if selector == "alloc" && state.is_uikit_class(&call.class) =>
        {
            None
        }
        other => Some(other),
    }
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
        if let Some(guest) = core.guest_class(&name) {
            let methods = if call.is_class_method {
                &guest.class_methods
            } else {
                &guest.instance_methods
            };
            if methods.iter().any(|(m, _)| m == selector) {
                return true;
            }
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
    state: &mut HleState,
    core: &mut BridgeCore,
    class: &str,
    call: &MsgCall,
) -> Result<MsgSendResult, BridgeError> {
    if core.is_guest_class(class) {
        // Guest IMP execution is R2. The NSObject basics ran
        // before the chain walk; everything else is reported.
        return Err(unknown_selector(&call.class, &call.selector));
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
    // A guest view controller as root controller: UIKit cannot
    // host it until guest IMP dispatch lands (R2/R3). Record it
    // and let the launch continue.
    if call.selector == "setRootViewController:" {
        let arg = call.args.ints[0];
        if arg != 0 && core.lookup_object(arg).is_none() {
            state.root_controller_addr = arg;
            return Ok(MsgSendResult::Void);
        }
    }
    let args = convert_uikit_args(state, core, call);
    let result = if call.is_class_method {
        state.uikit.dispatch_class(class, &call.selector, &args)
    } else {
        let handle = call.object.unwrap_or(0);
        state
            .uikit
            .dispatch_value(class, &call.selector, handle, &args)
    };
    match result {
        Ok(value) => {
            if call.selector == "makeKeyAndVisible" {
                state.app_window_addr = call.object_addr;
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
        Ok(value) => Ok(foundation_result(state, core, value)),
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
        "_Unwind_Resume" => c_fn::UNWIND_RESUME,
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
        let mut state = self.state.borrow_mut();
        call_c_fn(&mut state, core, index, gate)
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

fn call_c_fn(
    state: &mut HleState,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    match index {
        c_fn::UI_APPLICATION_MAIN => {
            let argv0 = if x[1] != 0 {
                core.read_u64(x[1])
                    .ok()
                    .and_then(|ptr| core.read_cstr(ptr).ok())
            } else {
                None
            };
            let principal = state.nsstring_value_of(core, x[2]);
            let delegate = state.nsstring_value_of(core, x[3]);
            state.main_record = Some(MainRecord {
                argc: x[0],
                argv0,
                principal_class_name: principal,
                delegate_class_name: delegate,
            });
            // R1: the app-environment launch sequence runs
            // host-side. Instantiating the guest delegate and
            // calling application:didFinishLaunchingWithOptions:
            // in guest code is R2.
            state.app.launch();
            gate.x[0] = 0;
        }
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
        // GCD runs synchronously on the calling path in R1:
        // blocks execute before the dispatch call returns. Real
        // queue scheduling is later work.
        c_fn::DISPATCH_ASYNC | c_fn::DISPATCH_SYNC => {
            run_block(core, x[1])?;
            gate.x[0] = 0;
        }
        c_fn::DISPATCH_ONCE => {
            let predicate = core.read_u64(x[0]).unwrap_or(0);
            if predicate != u64::MAX {
                run_block(core, x[1])?;
                core.write_u64(x[0], u64::MAX);
            }
            gate.x[0] = 0;
        }
        c_fn::DISPATCH_AFTER => {
            run_block(core, x[2])?;
            gate.x[0] = 0;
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
        c_fn::DISPATCH_GROUP_LEAVE => {
            let mut ready = Vec::new();
            if let Some(group) = state.groups.get_mut(&x[0]) {
                group.count -= 1;
                if group.count <= 0 {
                    ready = std::mem::take(&mut group.pending_blocks);
                }
            }
            for block in ready {
                run_block(core, block)?;
            }
            gate.x[0] = 0;
        }
        c_fn::DISPATCH_GROUP_NOTIFY => {
            let run_now = match state.groups.get_mut(&x[0]) {
                Some(group) if group.count > 0 => {
                    group.pending_blocks.push(x[2]);
                    false
                }
                _ => true,
            };
            if run_now {
                run_block(core, x[2])?;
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
            let values = parse_format_args(core, state, &fmt, &stack);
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
    let mut placeholder_classes: Vec<String> = state_ref.placeholders.iter().cloned().collect();
    for name in bridge.core.class_names() {
        if !state_ref.is_routed(&name)
            && !bridge.core.is_guest_class(&name)
            && !name.starts_with("__NSConcrete")
            && name != "__NSCFConstantString"
            && !placeholder_classes.contains(&name)
        {
            placeholder_classes.push(name);
        }
    }
    placeholder_classes.sort();
    let guest_classes: Vec<String> = bridge
        .core
        .class_names()
        .into_iter()
        .filter(|name| bridge.core.is_guest_class(name))
        .collect();
    let (selector_census, bulk_trap_hits) = crate::audit::census_from_core(&bridge.core);
    bulk_bound_symbols.sort();
    Ok(RealLaunchReport {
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
    })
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
        }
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
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
        // AVPlayer is a placeholder: no routing.
        assert!(!state.is_routed("AVPlayer"));
        let class_addr = {
            let superclass = state.superclass_of("AVPlayer");
            bridge
                .core
                .register_hle_class("AVPlayer", superclass.as_deref())
        };
        let allocated = dispatch_call(
            &mut state,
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
            &mut state,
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
            &mut state,
            &mut bridge.core,
            &call("AVPlayer", false, Some(handle), addr, "play", [0; 6]),
        );
        assert!(
            matches!(play, Err(BridgeError::UnknownSelector { .. })),
            "play returned {play:?}"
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
        let (mut bridge, state) = test_bridge();
        let text = "42.5";
        let cstr = bridge.core.data_slot(text.as_bytes());
        let cf = bridge.core.data_alloc(32, 8);
        bridge.core.write_u64(cf, bridge.core.cfstring_isa());
        bridge.core.write_u64(cf + 8, 0x7c8);
        bridge.core.write_u64(cf + 16, cstr);
        bridge.core.write_u64(cf + 24, text.len() as u64);

        let mut state = state.borrow_mut();
        let length = dispatch_call(
            &mut state,
            &mut bridge.core,
            &call("NSString", false, None, cf, "length", [0; 6]),
        )
        .unwrap();
        assert_eq!(length, MsgSendResult::Value(4));
        let double = dispatch_call(
            &mut state,
            &mut bridge.core,
            &call("NSString", false, None, cf, "doubleValue", [0; 6]),
        )
        .unwrap();
        assert_eq!(double, MsgSendResult::Double(42.5));
        let equal = dispatch_call(
            &mut state,
            &mut bridge.core,
            &call("NSString", false, None, cf, "isEqualToString:", [cf, 0, 0, 0, 0, 0]),
        )
        .unwrap();
        assert_eq!(equal, MsgSendResult::Value(1));
    }

    #[test]
    fn uikit_label_round_trip() {
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
        let label_class = bridge.core.class_object("UILabel").unwrap();
        let allocated = dispatch_call(
            &mut state,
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
        dispatch_call(&mut state, &mut bridge.core, &init).unwrap();
        let frame = dispatch_call(
            &mut state,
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
            &mut state,
            &mut bridge.core,
            &call("UILabel", false, Some(handle), addr, "setText:", [cf, 0, 0, 0, 0, 0]),
        )
        .unwrap();
        let got = dispatch_call(
            &mut state,
            &mut bridge.core,
            &call("UILabel", false, Some(handle), addr, "text", [0; 6]),
        )
        .unwrap();
        match got {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "NSString");
                assert_eq!(
                    state.foundation.nsstring_value(ObjectId(handle)).as_deref(),
                    Some("0")
                );
            }
            other => panic!("text returned {other:?}"),
        }
    }

    #[test]
    fn format_string_consumes_stack_arguments() {
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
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
        let result = dispatch_call(&mut state, &mut bridge.core, &format_call).unwrap();
        match result {
            MsgSendResult::Object { class, handle } => {
                assert_eq!(class, "NSString");
                assert_eq!(
                    state.foundation.nsstring_value(ObjectId(handle)).as_deref(),
                    Some("7+2.500000")
                );
            }
            other => panic!("stringWithFormat: returned {other:?}"),
        }
    }

    #[test]
    fn nsstring_from_class_reads_the_class_struct() {
        let (mut bridge, state) = test_bridge();
        let mut state = state.borrow_mut();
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
        call_c_fn(&mut state, &mut bridge.core, c_fn::NS_STRING_FROM_CLASS, &mut gate).unwrap();
        assert_eq!(
            state.nsstring_value_of(&mut bridge.core, gate.x[0]).as_deref(),
            Some("UILabel")
        );
    }
}
