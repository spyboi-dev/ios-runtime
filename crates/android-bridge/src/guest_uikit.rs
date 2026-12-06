//! Host presentation bridge for the guest UIKit dylib
//! (tools/guest-dylib/src/GuestUIKit.m).
//!
//! The guest dylib owns UIKit state: view frames, hierarchy,
//! label text, button titles and targets all live in guest
//! objects and guest IMPs serve the covered selectors. What
//! stays host-side is presentation: rendering, hit-testing,
//! and touch delivery run on a mirror tree in the host
//! UIKitRuntime. Every guest mutation calls one of the
//! IOSGuest* C functions below, which applies the same change
//! to the mirror view linked through `guest_views` (guest
//! address to host handle). The calls are plain C functions,
//! not ObjC dispatches, so the dispatch split stays clean:
//! covered UIKit selectors are guest-served and host routing
//! keeps only alloc/init plus this presentation bridge.

use std::cell::RefCell;
use std::rc::Rc;

use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{BridgeCore, DirectGate};
use uikit::{DispatchArg, DispatchValue};

use crate::hle_dispatch::{
    drain_uikit_pending, drive_guest_view_load, guest_controller_handle, guest_view_handle,
    HleState,
};

/// Bridge C function indices, appended after the existing
/// table (last assigned: UI_GRAPHICS_PUSH_CONTEXT = 274).
pub mod guest_fn {
    pub const VIEW_CREATED: u32 = 275;
    pub const VIEW_SET_FRAME: u32 = 276;
    pub const VIEW_ADD_SUBVIEW: u32 = 277;
    pub const VIEW_INSERT_SUBVIEW: u32 = 278;
    pub const VIEW_REMOVE_FROM_SUPERVIEW: u32 = 279;
    pub const VIEW_SET_BACKGROUND_COLOR: u32 = 280;
    pub const VIEW_SET_ALPHA: u32 = 281;
    pub const VIEW_SET_HIDDEN: u32 = 282;
    pub const VIEW_SET_TAG: u32 = 283;
    pub const VIEW_SET_NEEDS_DISPLAY: u32 = 284;
    pub const LABEL_SET_TEXT: u32 = 285;
    pub const LABEL_SET_FONT: u32 = 286;
    pub const LABEL_SET_TEXT_COLOR: u32 = 287;
    pub const LABEL_SET_ALIGNMENT: u32 = 288;
    pub const LABEL_SET_NUMBER_OF_LINES: u32 = 289;
    pub const BUTTON_SET_TITLE: u32 = 290;
    pub const BUTTON_SET_TITLE_COLOR: u32 = 291;
    pub const BUTTON_SET_IMAGE: u32 = 292;
    pub const BUTTON_ADD_TARGET: u32 = 293;
    pub const BUTTON_REMOVE_TARGET: u32 = 294;
    pub const IMAGE_VIEW_SET_IMAGE: u32 = 295;
    pub const CONTROL_SET_ENABLED: u32 = 296;
    pub const VIEW_CONTROLLER_SET_VIEW: u32 = 297;
    pub const WINDOW_SET_ROOT: u32 = 298;
    pub const WINDOW_MAKE_KEY_AND_VISIBLE: u32 = 299;
    pub const APPLICATION_MAIN: u32 = 300;
    pub const VIEW_SET_TRANSFORM: u32 = 301;
    pub const NAMED_IMAGE_SIZE: u32 = 302;
    pub const IMAGE_FROM_NSDATA: u32 = 303;
    pub const WINDOW_MAKE_KEY: u32 = 304;
    pub const VIEW_SAFE_AREA_INSETS: u32 = 305;
    pub const VIEW_SET_TINT_COLOR: u32 = 306;
}

/// Symbol name to bridge index, consulted by c_fn_for_symbol.
pub fn guest_fn_for_symbol(symbol: &str) -> Option<u32> {
    Some(match symbol {
        "_IOSGuestViewCreated" => guest_fn::VIEW_CREATED,
        "_IOSGuestViewSetFrame" => guest_fn::VIEW_SET_FRAME,
        "_IOSGuestViewAddSubview" => guest_fn::VIEW_ADD_SUBVIEW,
        "_IOSGuestViewInsertSubview" => guest_fn::VIEW_INSERT_SUBVIEW,
        "_IOSGuestViewRemoveFromSuperview" => guest_fn::VIEW_REMOVE_FROM_SUPERVIEW,
        "_IOSGuestViewSetBackgroundColor" => guest_fn::VIEW_SET_BACKGROUND_COLOR,
        "_IOSGuestViewSetAlpha" => guest_fn::VIEW_SET_ALPHA,
        "_IOSGuestViewSetHidden" => guest_fn::VIEW_SET_HIDDEN,
        "_IOSGuestViewSetTag" => guest_fn::VIEW_SET_TAG,
        "_IOSGuestViewSetNeedsDisplay" => guest_fn::VIEW_SET_NEEDS_DISPLAY,
        "_IOSGuestLabelSetText" => guest_fn::LABEL_SET_TEXT,
        "_IOSGuestLabelSetFont" => guest_fn::LABEL_SET_FONT,
        "_IOSGuestLabelSetTextColor" => guest_fn::LABEL_SET_TEXT_COLOR,
        "_IOSGuestLabelSetAlignment" => guest_fn::LABEL_SET_ALIGNMENT,
        "_IOSGuestLabelSetNumberOfLines" => guest_fn::LABEL_SET_NUMBER_OF_LINES,
        "_IOSGuestButtonSetTitle" => guest_fn::BUTTON_SET_TITLE,
        "_IOSGuestButtonSetTitleColor" => guest_fn::BUTTON_SET_TITLE_COLOR,
        "_IOSGuestButtonSetImage" => guest_fn::BUTTON_SET_IMAGE,
        "_IOSGuestButtonAddTarget" => guest_fn::BUTTON_ADD_TARGET,
        "_IOSGuestButtonRemoveTarget" => guest_fn::BUTTON_REMOVE_TARGET,
        "_IOSGuestImageViewSetImage" => guest_fn::IMAGE_VIEW_SET_IMAGE,
        "_IOSGuestControlSetEnabled" => guest_fn::CONTROL_SET_ENABLED,
        "_IOSGuestViewControllerSetView" => guest_fn::VIEW_CONTROLLER_SET_VIEW,
        "_IOSGuestWindowSetRoot" => guest_fn::WINDOW_SET_ROOT,
        "_IOSGuestWindowMakeKeyAndVisible" => guest_fn::WINDOW_MAKE_KEY_AND_VISIBLE,
        "_IOSGuestApplicationMain" => guest_fn::APPLICATION_MAIN,
        "_IOSGuestViewSetTransform" => guest_fn::VIEW_SET_TRANSFORM,
        "_IOSGuestNamedImageSize" => guest_fn::NAMED_IMAGE_SIZE,
        "_IOSGuestImageFromNSData" => guest_fn::IMAGE_FROM_NSDATA,
        "_IOSGuestWindowMakeKey" => guest_fn::WINDOW_MAKE_KEY,
        "_IOSGuestViewSafeAreaInsets" => guest_fn::VIEW_SAFE_AREA_INSETS,
        "_IOSGuestViewSetTintColor" => guest_fn::VIEW_SET_TINT_COLOR,
        _ => return None,
    })
}

/// View kinds the guest dylib reports at creation.
fn kind_class(kind: u64) -> &'static str {
    match kind {
        1 => "UILabel",
        2 => "UIButton",
        3 => "UIImageView",
        4 => "UIWindow",
        5 => "UIControl",
        _ => "UIView",
    }
}

fn double_at(gate: &DirectGate, index: usize) -> f64 {
    f64::from_bits(gate.v[index] as u64)
}

fn rect_arg(gate: &DirectGate) -> DispatchArg {
    DispatchArg::Rect(coregraphics::CGRect::new(
        double_at(gate, 0) as f32,
        double_at(gate, 1) as f32,
        double_at(gate, 2) as f32,
        double_at(gate, 3) as f32,
    ))
}

/// The mirror handle and class for a guest view address,
/// creating the mirror when the guest view has none yet
/// (a view the dylib initialized before this bridge ran).
fn mirror(state: &mut HleState, core: &BridgeCore, addr: u64) -> Option<(u64, &'static str)> {
    if addr == 0 {
        return None;
    }
    let kind = state.guest_view_kinds.get(&addr).copied().unwrap_or(0);
    if let Some(handle) = state.guest_views.get(&addr).copied() {
        return Some((handle, kind_class(kind)));
    }
    let handle = guest_view_handle(state, core, addr);
    if handle == 0 {
        return None;
    }
    Some((handle, kind_class(kind)))
}

fn dispatch(
    state: &mut HleState,
    class: &str,
    selector: &str,
    handle: u64,
    args: &[DispatchArg],
) {
    let _ = state.uikit.dispatch_value(class, selector, handle, args);
}

fn color_handle(state: &mut HleState, gate: &DirectGate, has: u64) -> u64 {
    if has == 0 {
        return 0;
    }
    match state.uikit.dispatch_class(
        "UIColor",
        "colorWithRed:green:blue:alpha:",
        &[
            DispatchArg::Number(double_at(gate, 0)),
            DispatchArg::Number(double_at(gate, 1)),
            DispatchArg::Number(double_at(gate, 2)),
            DispatchArg::Number(double_at(gate, 3)),
        ],
    ) {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => 0,
    }
}

/// Image kinds the guest dylib reports: 0 none, 1 symbol,
/// 2 named bundle image, 3 data image (host token).
fn image_handle(
    state: &mut HleState,
    kind: u64,
    name: &str,
    point_size: f64,
    weight: f64,
    scale: i64,
    token: u64,
) -> u64 {
    match kind {
        3 => token,
        2 => {
            if name.is_empty() {
                return 0;
            }
            match state
                .uikit
                .dispatch_class("UIImage", "imageNamed:", &[DispatchArg::Text(name.to_string())])
            {
                Ok(DispatchValue::Object(handle)) => handle,
                _ => 0,
            }
        }
        1 => {
            if name.is_empty() {
                return 0;
            }
            let config = match state.uikit.dispatch_class(
                "UIImageSymbolConfiguration",
                "configurationWithPointSize:weight:scale:",
                &[
                    DispatchArg::Number(point_size),
                    DispatchArg::Number(weight),
                    DispatchArg::Int(scale),
                ],
            ) {
                Ok(DispatchValue::Object(handle)) => handle,
                _ => 0,
            };
            let result = if config != 0 {
                state.uikit.dispatch_class(
                    "UIImage",
                    "systemImageNamed:withConfiguration:",
                    &[
                        DispatchArg::Text(name.to_string()),
                        DispatchArg::Object(config),
                    ],
                )
            } else {
                state.uikit.dispatch_class(
                    "UIImage",
                    "systemImageNamed:",
                    &[DispatchArg::Text(name.to_string())],
                )
            };
            match result {
                Ok(DispatchValue::Object(handle)) => handle,
                _ => 0,
            }
        }
        _ => 0,
    }
}

fn cstr(core: &BridgeCore, addr: u64) -> String {
    if addr == 0 {
        return String::new();
    }
    core.read_cstr(addr).unwrap_or_default()
}

/// Run one bridge C function. Arms that enter guest code
/// (window rooting, presentation) take the state borrow only
/// in short scopes, never across guest entry.
pub fn call_guest_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    match index {
        guest_fn::WINDOW_SET_ROOT => {
            let (window_addr, vc_addr) = (x[0], x[1]);
            let vc_handle = guest_controller_handle(cell, core, vc_addr);
            if vc_addr != 0 {
                drive_guest_view_load(cell, core, vc_addr)?;
            }
            let mut state = cell.borrow_mut();
            if vc_addr != 0 {
                state.root_controller_addr = vc_addr;
            }
            if let Some((window_handle, _)) = mirror(&mut state, core, window_addr) {
                dispatch(
                    &mut state,
                    "UIWindow",
                    "setRootViewController:",
                    window_handle,
                    &[DispatchArg::Object(vc_handle)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::WINDOW_MAKE_KEY_AND_VISIBLE => {
            let window_addr = x[0];
            let root = {
                let mut state = cell.borrow_mut();
                if window_addr != 0 {
                    state.app_window_addr = window_addr;
                    state.guest_window_addr = window_addr;
                }
                state.root_controller_addr
            };
            if root != 0 {
                drive_guest_view_load(cell, core, root)?;
            }
            {
                let mut state = cell.borrow_mut();
                if let Some((window_handle, _)) = mirror(&mut state, core, window_addr) {
                    state.guest_window_handle = window_handle;
                    dispatch(&mut state, "UIWindow", "makeKeyAndVisible", window_handle, &[]);
                }
            }
            drain_uikit_pending(cell, core);
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::VIEW_CONTROLLER_SET_VIEW => {
            let (vc_addr, view_addr) = (x[0], x[1]);
            let vc_handle = guest_controller_handle(cell, core, vc_addr);
            let mut state = cell.borrow_mut();
            let view_handle = mirror(&mut state, core, view_addr).map(|(h, _)| h).unwrap_or(0);
            if vc_handle != 0 {
                dispatch(
                    &mut state,
                    "UIViewController",
                    "setView:",
                    vc_handle,
                    &[DispatchArg::Object(view_handle)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        _ => {}
    }

    let mut state = cell.borrow_mut();
    match index {
        guest_fn::VIEW_CREATED => {
            let (addr, kind) = (x[0], x[1]);
            let class = kind_class(kind);
            if addr != 0 && !state.guest_views.contains_key(&addr) {
                if let Ok(DispatchValue::Object(handle)) =
                    state.uikit.dispatch_class(class, "alloc", &[])
                {
                    dispatch(&mut state, class, "initWithFrame:", handle, &[rect_arg(gate)]);
                    state.guest_views.insert(addr, handle);
                    state.guest_view_kinds.insert(addr, kind);
                    if kind == 4 {
                        state.guest_window_addr = addr;
                        state.guest_window_handle = handle;
                    }
                }
            }
        }
        guest_fn::VIEW_SET_FRAME => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(&mut state, class, "setFrame:", handle, &[rect_arg(gate)]);
            }
        }
        guest_fn::VIEW_ADD_SUBVIEW => {
            let parent = mirror(&mut state, core, x[0]);
            let child = mirror(&mut state, core, x[1]);
            if let (Some((parent_handle, parent_class)), Some((child_handle, _))) = (parent, child)
            {
                dispatch(
                    &mut state,
                    parent_class,
                    "addSubview:",
                    parent_handle,
                    &[DispatchArg::Object(child_handle)],
                );
            }
        }
        guest_fn::VIEW_INSERT_SUBVIEW => {
            let parent = mirror(&mut state, core, x[0]);
            let child = mirror(&mut state, core, x[1]);
            if let (Some((parent_handle, parent_class)), Some((child_handle, _))) = (parent, child)
            {
                dispatch(
                    &mut state,
                    parent_class,
                    "insertSubview:atIndex:",
                    parent_handle,
                    &[DispatchArg::Object(child_handle), DispatchArg::Int(x[2] as i64)],
                );
            }
        }
        guest_fn::VIEW_REMOVE_FROM_SUPERVIEW => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(&mut state, class, "removeFromSuperview", handle, &[]);
            }
        }
        guest_fn::VIEW_SET_BACKGROUND_COLOR => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    class,
                    "setBackgroundColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::VIEW_SET_ALPHA => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setAlpha:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
            }
        }
        guest_fn::VIEW_SET_HIDDEN => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setHidden:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::VIEW_SET_TAG => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setTag:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::VIEW_SET_TINT_COLOR => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    class,
                    "setTintColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::VIEW_SET_NEEDS_DISPLAY => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(&mut state, class, "setNeedsDisplay", handle, &[]);
            }
        }
        guest_fn::LABEL_SET_TEXT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let text = cstr(core, x[1]);
                dispatch(
                    &mut state,
                    "UILabel",
                    "setText:",
                    handle,
                    &[DispatchArg::Text(text)],
                );
            }
        }
        guest_fn::LABEL_SET_FONT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let size = double_at(gate, 0);
                let weight = double_at(gate, 1);
                let italic = x[1] != 0;
                let mono = x[2] != 0;
                let font = if mono {
                    state.uikit.dispatch_class(
                        "UIFont",
                        "monospacedSystemFontOfSize:weight:",
                        &[DispatchArg::Number(size), DispatchArg::Number(weight)],
                    )
                } else if italic {
                    state.uikit.dispatch_class(
                        "UIFont",
                        "italicSystemFontOfSize:",
                        &[DispatchArg::Number(size)],
                    )
                } else {
                    state.uikit.dispatch_class(
                        "UIFont",
                        "systemFontOfSize:weight:",
                        &[DispatchArg::Number(size), DispatchArg::Number(weight)],
                    )
                };
                if let Ok(DispatchValue::Object(font_handle)) = font {
                    dispatch(
                        &mut state,
                        "UILabel",
                        "setFont:",
                        handle,
                        &[DispatchArg::Object(font_handle)],
                    );
                }
            }
        }
        guest_fn::LABEL_SET_TEXT_COLOR => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    "UILabel",
                    "setTextColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::LABEL_SET_ALIGNMENT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UILabel",
                    "setTextAlignment:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::LABEL_SET_NUMBER_OF_LINES => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UILabel",
                    "setNumberOfLines:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::BUTTON_SET_TITLE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let title = cstr(core, x[1]);
                dispatch(
                    &mut state,
                    "UIButton",
                    "setTitle:forState:",
                    handle,
                    &[DispatchArg::Text(title), DispatchArg::Int(x[2] as i64)],
                );
            }
        }
        guest_fn::BUTTON_SET_TITLE_COLOR => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    "UIButton",
                    "setTitleColor:forState:",
                    handle,
                    &[DispatchArg::Object(color), DispatchArg::Int(x[2] as i64)],
                );
            }
        }
        guest_fn::BUTTON_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[1]);
                let image = image_handle(
                    &mut state,
                    x[3],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[2] as i64,
                    x[5],
                );
                dispatch(
                    &mut state,
                    "UIButton",
                    "setImage:forState:",
                    handle,
                    &[DispatchArg::Object(image), DispatchArg::Int(x[4] as i64)],
                );
            }
        }
        guest_fn::BUTTON_ADD_TARGET => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                let selector = cstr(core, x[2]);
                dispatch(
                    &mut state,
                    class,
                    "addTarget:action:forControlEvents:",
                    handle,
                    &[
                        DispatchArg::Object(x[1]),
                        DispatchArg::Text(selector),
                        DispatchArg::Int(x[3] as i64),
                    ],
                );
            }
        }
        guest_fn::BUTTON_REMOVE_TARGET => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                let selector = cstr(core, x[2]);
                dispatch(
                    &mut state,
                    class,
                    "removeTarget:action:forControlEvents:",
                    handle,
                    &[
                        DispatchArg::Object(x[1]),
                        DispatchArg::Text(selector),
                        DispatchArg::Int(x[3] as i64),
                    ],
                );
            }
        }
        guest_fn::IMAGE_VIEW_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[1]);
                let image = image_handle(
                    &mut state,
                    x[3],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[2] as i64,
                    x[4],
                );
                dispatch(
                    &mut state,
                    "UIImageView",
                    "setImage:",
                    handle,
                    &[DispatchArg::Object(image)],
                );
            }
        }
        guest_fn::CONTROL_SET_ENABLED => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIControl",
                    "setEnabled:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::VIEW_SET_TRANSFORM => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setTransform:",
                    handle,
                    &[DispatchArg::Transform([
                        double_at(gate, 0),
                        double_at(gate, 1),
                        double_at(gate, 2),
                        double_at(gate, 3),
                        double_at(gate, 4),
                        double_at(gate, 5),
                    ])],
                );
            }
        }
        guest_fn::NAMED_IMAGE_SIZE => {
            // x[0] name cstr, x[1]/x[2] out width/height
            // (double*). Returns 1 when the bundle image
            // exists, with its point size written out.
            let name = cstr(core, x[0]);
            let handle = image_handle(&mut state, 2, &name, 0.0, 0.0, 2, 0);
            if handle == 0 {
                gate.x[0] = 0;
                return Ok(());
            }
            let (w, h) = match state.uikit.dispatch_value("UIImage", "size", handle, &[]) {
                Ok(DispatchValue::Size(size)) => (size.width as f64, size.height as f64),
                _ => (0.0, 0.0),
            };
            drop(state);
            let _ = core.write_bytes(x[1], &w.to_le_bytes());
            let _ = core.write_bytes(x[2], &h.to_le_bytes());
            gate.x[0] = 1;
            return Ok(());
        }
        guest_fn::IMAGE_FROM_NSDATA => {
            // x[0] NSData address, x[1]/x[2] out width/height.
            // Returns the host image token (0 on failure).
            let scale = double_at(gate, 0);
            let bytes = state
                .foundation_id_of(core, x[0])
                .and_then(|id| state.foundation.nsdata_bytes(id))
                .unwrap_or_default();
            let handle = state
                .uikit
                .image_from_data(&bytes, if scale > 0.0 { scale as f32 } else { 1.0 })
                .unwrap_or(0);
            if handle == 0 {
                gate.x[0] = 0;
                return Ok(());
            }
            let (w, h) = match state.uikit.dispatch_value("UIImage", "size", handle, &[]) {
                Ok(DispatchValue::Size(size)) => (size.width as f64, size.height as f64),
                _ => (0.0, 0.0),
            };
            drop(state);
            let _ = core.write_bytes(x[1], &w.to_le_bytes());
            let _ = core.write_bytes(x[2], &h.to_le_bytes());
            gate.x[0] = handle;
            return Ok(());
        }
        guest_fn::WINDOW_MAKE_KEY => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(&mut state, "UIWindow", "makeKeyWindow", handle, &[]);
            }
        }
        guest_fn::VIEW_SAFE_AREA_INSETS => {
            // Returns UIEdgeInsets in v0..v3 (top, left,
            // bottom, right) from the mirror view.
            let mut values = [0.0f64; 4];
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                if let Ok(DispatchValue::Insets(top, left, bottom, right)) =
                    state.uikit.dispatch_value(class, "safeAreaInsets", handle, &[])
                {
                    values = [top as f64, left as f64, bottom as f64, right as f64];
                }
            }
            drop(state);
            for (i, value) in values.iter().enumerate() {
                gate.v[i] = value.to_bits() as u128;
            }
            gate.x[0] = 0;
            return Ok(());
        }
        _ => {}
    }
    gate.x[0] = 0;
    Ok(())
}
