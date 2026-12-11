//! Framework Wave 2, misc: application, device, screen,
//! traits, pasteboard, gestures, menus, scenes, appearance
//! proxies, motion effects, feedback, visual effects,
//! constraints and anchors, compositional layout objects,
//! animations, graphics contexts, bezier paths, printing.

use super::containers;
#[allow(unused_imports)]
use super::controls;
use super::text;
use super::*;
use crate::*;
use coregraphics::CGImage;

pub const APP_HANDLE: u64 = 0x5ca1_0001;
pub const DEVICE_HANDLE: u64 = 0x5ca1_0002;
pub const GENERAL_PASTEBOARD_HANDLE: u64 = 0x5ca1_0003;

fn dv_int(v: i64) -> DispatchValue {
    DispatchValue::Int(v as u64)
}

fn ref_arg(args: &[DispatchArg], i: usize) -> ObjRef {
    match args.get(i) {
        Some(DispatchArg::Guest(g)) => ObjRef::guest(*g),
        Some(DispatchArg::Object(o)) => ObjRef::handle(*o),
        _ => ObjRef::default(),
    }
}

fn ref_value(r: ObjRef) -> DispatchValue {
    if r.guest {
        DispatchValue::Guest(r.id)
    } else {
        DispatchValue::Object(r.id)
    }
}

fn text_arg(args: &[DispatchArg], i: usize) -> String {
    match args.get(i) {
        Some(DispatchArg::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

fn int_arg(args: &[DispatchArg], i: usize) -> i64 {
    match args.get(i) {
        Some(DispatchArg::Int(v)) => *v,
        Some(DispatchArg::Number(v)) => *v as i64,
        Some(DispatchArg::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn float_arg(args: &[DispatchArg], i: usize) -> f64 {
    match args.get(i) {
        Some(DispatchArg::Number(v)) => *v,
        Some(DispatchArg::Int(v)) => *v as f64,
        Some(DispatchArg::Date(v)) => *v,
        _ => 0.0,
    }
}

fn bool_arg(args: &[DispatchArg], i: usize) -> bool {
    match args.get(i) {
        Some(DispatchArg::Bool(b)) => *b,
        Some(DispatchArg::Int(v)) => *v != 0,
        _ => false,
    }
}

fn object_arg(args: &[DispatchArg], i: usize) -> u64 {
    match args.get(i) {
        Some(DispatchArg::Object(o)) => *o,
        Some(DispatchArg::Guest(g)) => *g,
        _ => 0,
    }
}

fn objects_arg(args: &[DispatchArg], i: usize) -> Vec<u64> {
    match args.get(i) {
        Some(DispatchArg::Objects(o)) => o.clone(),
        _ => Vec::new(),
    }
}

fn texts_arg(args: &[DispatchArg], i: usize) -> Vec<String> {
    match args.get(i) {
        Some(DispatchArg::Texts(t)) => t.clone(),
        _ => Vec::new(),
    }
}

fn point_arg(args: &[DispatchArg], i: usize) -> CGPoint {
    match args.get(i) {
        Some(DispatchArg::Point(p)) => *p,
        _ => CGPoint::new(0.0, 0.0),
    }
}

fn rect_arg(args: &[DispatchArg], i: usize) -> CGRect {
    match args.get(i) {
        Some(DispatchArg::Rect(r)) => *r,
        _ => CGRect::new(0.0, 0.0, 0.0, 0.0),
    }
}


// ---------------------------------------------------------------
// UIApplication
// ---------------------------------------------------------------

fn app_dispatch(rt: &mut UIKitRuntime, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "delegate" => ref_value(rt.wave2.app.delegate),
        "setDelegate:" => {
            rt.wave2.app.delegate = ref_arg(args, 0);
            DispatchValue::Void
        }
        "applicationState" => dv_int(rt.wave2.app.state),
        "applicationIconBadgeNumber" => dv_int(rt.wave2.app.badge),
        "setApplicationIconBadgeNumber:" => {
            rt.wave2.app.badge = int_arg(args, 0);
            DispatchValue::Void
        }
        "keyWindow" => DispatchValue::Object(rt.wave2.key_window),
        "windows" => DispatchValue::Objects(
            rt.windows.keys().map(|w| w.0 as u64).collect(),
        ),
        "statusBarStyle" => dv_int(rt.wave2.app.status_bar_style),
        "setStatusBarStyle:" | "setStatusBarStyle:animated:" => {
            rt.wave2.app.status_bar_style = int_arg(args, 0);
            DispatchValue::Void
        }
        "isStatusBarHidden" => dv_int(i64::from(rt.wave2.app.status_bar_hidden)),
        "setStatusBarHidden:" | "setStatusBarHidden:withAnimation:" => {
            rt.wave2.app.status_bar_hidden = bool_arg(args, 0);
            DispatchValue::Void
        }
        "statusBarOrientation" => dv_int(rt.wave2.app.status_bar_orientation),
        "statusBarFrame" => {
            let bounds = main_screen_bounds();
            DispatchValue::Rect(CGRect::new(0.0, 0.0, bounds.size.width, 47.0))
        }
        "isNetworkActivityIndicatorVisible" => dv_int(i64::from(rt.wave2.app.network_indicator)),
        "setNetworkActivityIndicatorVisible:" => {
            rt.wave2.app.network_indicator = bool_arg(args, 0);
            DispatchValue::Void
        }
        "isIdleTimerDisabled" => dv_int(i64::from(rt.wave2.app.idle_timer_disabled)),
        "setIdleTimerDisabled:" => {
            rt.wave2.app.idle_timer_disabled = bool_arg(args, 0);
            DispatchValue::Void
        }
        "openURL:" => {
            let url = text_arg(args, 0);
            let opened = can_open_url(rt, &url);
            if opened {
                rt.wave2.app.opened_urls.push(url);
            }
            dv_int(i64::from(opened))
        }
        "openURL:options:completionHandler:" => {
            let url = text_arg(args, 0);
            let opened = can_open_url(rt, &url);
            if opened {
                rt.wave2.app.opened_urls.push(url);
            }
            let completion = object_arg(args, 2);
            if completion != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block: 0,
                    completion,
                    duration: 0.0,
                });
            }
            DispatchValue::Void
        }
        "canOpenURL:" => dv_int(i64::from(can_open_url(rt, &text_arg(args, 0)))),
        "beginIgnoringInteractionEvents" => {
            rt.wave2.app.ignoring_events = true;
            DispatchValue::Void
        }
        "endIgnoringInteractionEvents" => {
            rt.wave2.app.ignoring_events = false;
            DispatchValue::Void
        }
        "isIgnoringInteractionEvents" => dv_int(i64::from(rt.wave2.app.ignoring_events)),
        "beginBackgroundTaskWithName:expirationHandler:" | "beginBackgroundTaskWithExpirationHandler:" => {
            let handler = if selector == "beginBackgroundTaskWithName:expirationHandler:" {
                object_arg(args, 1)
            } else {
                object_arg(args, 0)
            };
            rt.wave2.app.next_task_id += 1;
            let id = rt.wave2.app.next_task_id;
            rt.wave2.app.background_tasks.insert(id, handler);
            DispatchValue::Object(id)
        }
        "endBackgroundTask:" => {
            rt.wave2.app.background_tasks.remove(&object_arg(args, 0));
            DispatchValue::Void
        }
        "backgroundTimeRemaining" => DispatchValue::Double(180.0),
        "registerForRemoteNotifications" => {
            rt.wave2.app.registered_remote = true;
            DispatchValue::Void
        }
        "unregisterForRemoteNotifications" => {
            rt.wave2.app.registered_remote = false;
            DispatchValue::Void
        }
        "isRegisteredForRemoteNotifications" => dv_int(i64::from(rt.wave2.app.registered_remote)),
        "setMinimumBackgroundFetchInterval:" => {
            rt.wave2.app.min_fetch_interval = float_arg(args, 0);
            DispatchValue::Void
        }
        "shortcutItems" => DispatchValue::Objects(rt.wave2.app.shortcut_items.clone()),
        "setShortcutItems:" => {
            rt.wave2.app.shortcut_items = objects_arg(args, 0);
            DispatchValue::Void
        }
        "applicationSupportsShakeToEdit" => dv_int(i64::from(rt.wave2.app.shake_to_edit)),
        "setApplicationSupportsShakeToEdit:" => {
            rt.wave2.app.shake_to_edit = bool_arg(args, 0);
            DispatchValue::Void
        }
        "backgroundRefreshStatus" => dv_int(rt.wave2.app.background_refresh_status),
        "preferredContentSizeCategory" => {
            let category = rt.wave2.app.content_size_category.clone();
            DispatchValue::Text(if category.is_empty() {
                "UICTContentSizeCategoryL".to_string()
            } else {
                category
            })
        }
        "userInterfaceLayoutDirection" => dv_int(rt.wave2.app.layout_direction),
        "supportsMultipleScenes" => dv_int(i64::from(rt.wave2.app.supports_multiple_scenes)),
        "connectedScenes" => DispatchValue::Objects(vec![default_scene(rt)]),
        "openSessions" => DispatchValue::Objects(Vec::new()),
        "requestSceneSessionActivation:userActivity:options:errorHandler:" => DispatchValue::Void,
        "requestSceneSessionDestruction:options:errorHandler:" => DispatchValue::Void,
        "sendEvent:" => DispatchValue::Void,
        "sendAction:to:from:forEvent:" => {
            let action = text_arg(args, 0);
            let target = ref_arg(args, 1);
            let sender = object_arg(args, 2);
            if target.id != 0 {
                rt.wave2.pending_events.push(Wave2Event::Action {
                    sender: ViewId(sender as u32),
                    target: target.id,
                    action,
                });
                dv_int(1)
            } else {
                dv_int(0)
            }
        }
        "targetForAction:withSender:" => {
            let action = text_arg(args, 0);
            DispatchValue::Object(rt.target_for_action(APP_HANDLE, &action))
        }
        "endBackgroundTaskWithIdentifier:" => {
            rt.wave2.app.background_tasks.remove(&(int_arg(args, 0) as u64));
            DispatchValue::Void
        }
        "currentEvent" => {
            let event = rt.alloc_aux("UIEvent");
            rt.setup_aux_state(event, "UIEvent");
            DispatchValue::Object(event)
        }
        "exclusiveTouch" => dv_int(i64::from(rt.wave2.app.exclusive_touch)),
        "setExclusiveTouch:" => {
            rt.wave2.app.exclusive_touch = bool_arg(args, 0);
            DispatchValue::Void
        }
        "currentUserNotificationSettings" => DispatchValue::Object(0),
        "scheduledLocalNotifications" => DispatchValue::Objects(Vec::new()),
        "cancelAllLocalNotifications" => DispatchValue::Void,
        "scheduleLocalNotification:" => DispatchValue::Void,
        "cancelLocalNotification:" => DispatchValue::Void,
        "presentLocalNotificationNow:" => DispatchValue::Void,
        "registerUserNotificationSettings:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

/// Whether a URL can be opened: web URLs, mail/tel/sms, the
/// app's own bundle schemes, and settings.
fn can_open_url(rt: &UIKitRuntime, url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let scheme = scheme.to_lowercase();
    if matches!(
        scheme.as_str(),
        "http" | "https" | "mailto" | "tel" | "sms" | "facetime" | "app-settings" | "maps" | "music"
    ) {
        return true;
    }
    rt.wave2
        .app
        .bundle_schemes
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&scheme))
}

// ---------------------------------------------------------------
// UIDevice
// ---------------------------------------------------------------

fn device_dispatch(rt: &mut UIKitRuntime, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "name" => DispatchValue::Text("iPhone".to_string()),
        "systemName" => DispatchValue::Text("iOS".to_string()),
        "systemVersion" => DispatchValue::Text("17.0".to_string()),
        "model" => DispatchValue::Text("iPhone".to_string()),
        "localizedModel" => DispatchValue::Text("iPhone".to_string()),
        "userInterfaceIdiom" => dv_int(0),
        "identifierForVendor" => {
            let identifier = rt.wave2.app.vendor_identifier.clone();
            DispatchValue::Text(if identifier.is_empty() {
                "00000000-0000-0000-0000-000000000001".to_string()
            } else {
                identifier
            })
        }
        "isMultitaskingSupported" => dv_int(1),
        "isBatteryMonitoringEnabled" => dv_int(i64::from(rt.wave2.device.battery_monitoring)),
        "setBatteryMonitoringEnabled:" => {
            rt.wave2.device.battery_monitoring = bool_arg(args, 0);
            DispatchValue::Void
        }
        "batteryLevel" => DispatchValue::Double(0.85),
        "batteryState" => dv_int(2),
        "isProximityMonitoringEnabled" => dv_int(i64::from(rt.wave2.device.proximity_monitoring)),
        "setProximityMonitoringEnabled:" => {
            rt.wave2.device.proximity_monitoring = bool_arg(args, 0);
            DispatchValue::Void
        }
        "proximityState" => dv_int(i64::from(rt.wave2.device.proximity_state)),
        "orientation" => dv_int(rt.wave2.device.orientation),
        "isGeneratingDeviceOrientationNotifications" => {
            dv_int(i64::from(rt.wave2.device.generating_orientation))
        }
        "beginGeneratingDeviceOrientationNotifications" => {
            rt.wave2.device.generating_orientation = true;
            DispatchValue::Void
        }
        "endGeneratingDeviceOrientationNotifications" => {
            rt.wave2.device.generating_orientation = false;
            DispatchValue::Void
        }
        "playInputClick" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// UIScreen
// ---------------------------------------------------------------

fn screen_dispatch(rt: &mut UIKitRuntime, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let bounds = main_screen_bounds();
    let result = match selector {
        "bounds" => DispatchValue::Rect(bounds),
        "applicationFrame" => DispatchValue::Rect(CGRect::new(
            0.0,
            47.0,
            bounds.size.width,
            bounds.size.height - 47.0,
        )),
        "scale" => DispatchValue::Double(3.0),
        "nativeScale" => DispatchValue::Double(3.0),
        "nativeBounds" => DispatchValue::Rect(CGRect::new(
            0.0,
            0.0,
            bounds.size.width * 3.0,
            bounds.size.height * 3.0,
        )),
        "brightness" => DispatchValue::Double(rt.wave2.screen.brightness),
        "setBrightness:" => {
            rt.wave2.screen.brightness = float_arg(args, 0).clamp(0.0, 1.0);
            DispatchValue::Void
        }
        "isCaptured" => dv_int(i64::from(rt.wave2.screen.captured)),
        "wantsSoftwareDimming" => dv_int(i64::from(rt.wave2.screen.wants_dimming)),
        "setWantsSoftwareDimming:" => {
            rt.wave2.screen.wants_dimming = bool_arg(args, 0);
            DispatchValue::Void
        }
        "overscanCompensation" => dv_int(rt.wave2.screen.overscan),
        "setOverscanCompensation:" => {
            rt.wave2.screen.overscan = int_arg(args, 0);
            DispatchValue::Void
        }
        "maximumFramesPerSecond" => dv_int(rt.wave2.screen.maximum_frames_per_second),
        "traitCollection" => DispatchValue::Object(current_traits(rt)),
        "coordinateSpace" => DispatchValue::Object(coordinate_space_for(rt, MAIN_SCREEN_HANDLE)),
        "fixedCoordinateSpace" => DispatchValue::Object(coordinate_space_for(rt, MAIN_SCREEN_HANDLE)),
        "availableModes" => DispatchValue::Objects(Vec::new()),
        "preferredMode" => DispatchValue::Object(0),
        "currentMode" => DispatchValue::Object(0),
        "setCurrentMode:" => DispatchValue::Void,
        "mirroredScreen" => DispatchValue::Object(0),
        "focusSystem" => DispatchValue::Object(rt.alloc_aux("UIFocusSystem")),
        "snapshotViewAfterScreenUpdates:" => {
            let view = rt.alloc_view("UIView").unwrap_or(ViewId(0));
            let _ = rt.init_with_frame(view, bounds);
            DispatchValue::Object(view.0 as u64)
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// UITraitCollection
// ---------------------------------------------------------------

/// The current trait collection object, created on demand.
pub fn current_traits(rt: &mut UIKitRuntime) -> u64 {
    if rt.wave2.current_traits != 0 {
        return rt.wave2.current_traits;
    }
    let bounds = main_screen_bounds();
    let handle = rt.alloc_aux("UITraitCollection");
    rt.wave2.trait_objects.insert(
        handle,
        TraitState {
            style: 1,
            horizontal_size: if bounds.size.width >= 768.0 { 2 } else { 1 },
            vertical_size: 2,
            display_scale: 3.0,
            idiom: 0,
            layout_direction: rt.wave2.app.layout_direction,
            ..Default::default()
        },
    );
    rt.wave2.current_traits = handle;
    handle
}

fn trait_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let state = rt.wave2.trait_objects.get(&handle).cloned().unwrap_or_default();
    let result = match selector {
        "userInterfaceStyle" => dv_int(state.style),
        "horizontalSizeClass" => dv_int(state.horizontal_size),
        "verticalSizeClass" => dv_int(state.vertical_size),
        "displayScale" => DispatchValue::Double(state.display_scale),
        "userInterfaceIdiom" => dv_int(state.idiom),
        "layoutDirection" => dv_int(state.layout_direction),
        "preferredContentSizeCategory" => DispatchValue::Text(state.content_size_category.clone()),
        "accessibilityContrast" => dv_int(state.accessibility_contrast),
        "legibilityWeight" => dv_int(state.legibility_weight),
        "userInterfaceLevel" => dv_int(state.interface_level),
        "forceTouchCapability" => dv_int(state.force_touch),
        "displayGamut" => dv_int(state.display_gamut),
        "imageConfiguration" => {
            let config = rt.alloc_aux("UIImageSymbolConfiguration");
            rt.setup_aux_state(config, "UIImageSymbolConfiguration");
            DispatchValue::Object(config)
        }
        "activeAppearance" => dv_int(state.active_appearance),
        "containsTraitsInCollection:" => {
            let other = object_arg(args, 0);
            let other_state = rt.wave2.trait_objects.get(&other).cloned().unwrap_or_default();
            let contains = (other_state.style == 0 || other_state.style == state.style)
                && (other_state.horizontal_size == 0 || other_state.horizontal_size == state.horizontal_size)
                && (other_state.vertical_size == 0 || other_state.vertical_size == state.vertical_size)
                && (other_state.idiom == -1 || other_state.idiom == state.idiom);
            dv_int(i64::from(contains))
        }
        "isEqual:" => dv_int(i64::from(object_arg(args, 0) == handle)),
        "traitCollectionByModifyingTraits:" => {
            let copy = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(copy, state.clone());
            let block = object_arg(args, 0);
            if block != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block,
                    completion: copy,
                    duration: 0.0,
                });
            }
            DispatchValue::Object(copy)
        }
        "initWithUserInterfaceStyle:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.style = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithHorizontalSizeClass:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.horizontal_size = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithVerticalSizeClass:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.vertical_size = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithDisplayScale:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.display_scale = float_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithUserInterfaceIdiom:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.idiom = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithLayoutDirection:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.layout_direction = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithPreferredContentSizeCategory:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.content_size_category = text_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithAccessibilityContrast:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.accessibility_contrast = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithLegibilityWeight:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.legibility_weight = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithUserInterfaceLevel:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.interface_level = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithForceTouchCapability:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.force_touch = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithDisplayGamut:" => {
            if let Some(s) = rt.wave2.trait_objects.get_mut(&handle) {
                s.display_gamut = int_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithTraitsFromCollections:" => {
            let list = objects_arg(args, 0);
            let mut merged = TraitState::default();
            for item in list {
                if let Some(s) = rt.wave2.trait_objects.get(&item) {
                    if s.style != 0 {
                        merged.style = s.style;
                    }
                    if s.horizontal_size != 0 {
                        merged.horizontal_size = s.horizontal_size;
                    }
                    if s.vertical_size != 0 {
                        merged.vertical_size = s.vertical_size;
                    }
                    if s.display_scale != 0.0 {
                        merged.display_scale = s.display_scale;
                    }
                    merged.idiom = s.idiom;
                    merged.layout_direction = s.layout_direction;
                    if !s.content_size_category.is_empty() {
                        merged.content_size_category = s.content_size_category.clone();
                    }
                    merged.accessibility_contrast = s.accessibility_contrast;
                    merged.legibility_weight = s.legibility_weight;
                    merged.interface_level = s.interface_level;
                    merged.force_touch = s.force_touch;
                    merged.display_gamut = s.display_gamut;
                }
            }
            rt.wave2.trait_objects.insert(handle, merged);
            DispatchValue::Object(handle)
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// UIPasteboard
// ---------------------------------------------------------------

fn pasteboard_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    if !rt.wave2.pasteboards.contains_key(&handle) {
        rt.wave2.pasteboards.insert(
            handle,
            PasteboardState {
                name: if handle == GENERAL_PASTEBOARD_HANDLE {
                    "com.apple.UIKit.pboard.general".to_string()
                } else {
                    String::new()
                },
                ..Default::default()
            },
        );
    }
    let result = match selector {
        "name" => DispatchValue::Text(
            rt.wave2.pasteboards.get(&handle).map(|p| p.name.clone()).unwrap_or_default(),
        ),
        "isPersistent" => dv_int(i64::from(
            rt.wave2.pasteboards.get(&handle).map(|p| p.persistent).unwrap_or(false),
        )),
        "setPersistent:" => {
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.persistent = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "changeCount" => dv_int(
            rt.wave2.pasteboards.get(&handle).map(|p| p.change_count).unwrap_or(0),
        ),
        "numberOfItems" => dv_int(
            rt.wave2.pasteboards.get(&handle).map(|p| p.items.len() as i64).unwrap_or(0),
        ),
        "string" => {
            let string = rt
                .wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .and_then(|i| i.string.clone())
                .unwrap_or_default();
            if string.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(string)
            }
        }
        "setString:" => {
            let string = text_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = vec![PasteboardItem {
                    string: Some(string),
                    ..Default::default()
                }];
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "strings" => DispatchValue::Texts(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().filter_map(|i| i.string.clone()).collect())
                .unwrap_or_default(),
        ),
        "setStrings:" => {
            let strings = texts_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = strings
                    .into_iter()
                    .map(|s| PasteboardItem {
                        string: Some(s),
                        ..Default::default()
                    })
                    .collect();
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "hasStrings" => dv_int(i64::from(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().any(|i| i.string.is_some()))
                .unwrap_or(false),
        )),
        "image" => DispatchValue::Object(
            rt.wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .map(|i| i.image)
                .unwrap_or(0),
        ),
        "setImage:" => {
            let image = object_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = vec![PasteboardItem {
                    image,
                    ..Default::default()
                }];
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "images" => DispatchValue::Objects(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().map(|i| i.image).filter(|i| *i != 0).collect())
                .unwrap_or_default(),
        ),
        "setImages:" => {
            let images = objects_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = images
                    .into_iter()
                    .map(|image| PasteboardItem {
                        image,
                        ..Default::default()
                    })
                    .collect();
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "hasImages" => dv_int(i64::from(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().any(|i| i.image != 0))
                .unwrap_or(false),
        )),
        "URL" => {
            let url = rt
                .wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .map(|i| i.url.clone())
                .unwrap_or_default();
            if url.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(url)
            }
        }
        "setURL:" => {
            let url = text_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = vec![PasteboardItem {
                    url,
                    ..Default::default()
                }];
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "URLs" => DispatchValue::Texts(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().map(|i| i.url.clone()).filter(|u| !u.is_empty()).collect())
                .unwrap_or_default(),
        ),
        "setURLs:" => {
            let urls = texts_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = urls
                    .into_iter()
                    .map(|url| PasteboardItem {
                        url,
                        ..Default::default()
                    })
                    .collect();
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "hasColors" => dv_int(i64::from(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().any(|i| i.color != 0))
                .unwrap_or(false),
        )),
        "pasteboardTypesForItemSet:" => {
            let types = rt
                .wave2
                .pasteboards
                .get(&handle)
                .map(|p| {
                    let mut types = Vec::new();
                    for item in &p.items {
                        if item.string.is_some() {
                            types.push("public.utf8-plain-text".to_string());
                        }
                        if item.image != 0 {
                            types.push("public.png".to_string());
                        }
                        if !item.url.is_empty() {
                            types.push("public.url".to_string());
                        }
                        for key in item.data.keys() {
                            types.push(key.clone());
                        }
                    }
                    types.sort();
                    types.dedup();
                    types
                })
                .unwrap_or_default();
            DispatchValue::Texts(types)
        }
        "hasURLs" => dv_int(i64::from(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().any(|i| !i.url.is_empty()))
                .unwrap_or(false),
        )),
        "color" => DispatchValue::Object(
            rt.wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .map(|i| i.color)
                .unwrap_or(0),
        ),
        "setColor:" => {
            let color = object_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = vec![PasteboardItem {
                    color,
                    ..Default::default()
                }];
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "colors" => DispatchValue::Objects(
            rt.wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.iter().map(|i| i.color).filter(|c| *c != 0).collect())
                .unwrap_or_default(),
        ),
        "setColors:" => {
            let colors = objects_arg(args, 0);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = colors
                    .into_iter()
                    .map(|color| PasteboardItem {
                        color,
                        ..Default::default()
                    })
                    .collect();
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "dataForPasteboardType:" => {
            let kind = text_arg(args, 0);
            let data = rt
                .wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .and_then(|i| i.data.get(&kind).cloned())
                .unwrap_or_default();
            DispatchValue::Data(data)
        }
        "setData:forPasteboardType:" => {
            let data = match args.first() {
                Some(DispatchArg::Data(d)) => d.clone(),
                _ => Vec::new(),
            };
            let kind = text_arg(args, 1);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                if p.items.is_empty() {
                    p.items.push(PasteboardItem::default());
                }
                p.items[0].data.insert(kind, data);
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "valueForPasteboardType:" => {
            let kind = text_arg(args, 0);
            let item = rt
                .wave2
                .pasteboards
                .get(&handle)
                .and_then(|p| p.items.first())
                .cloned()
                .unwrap_or_default();
            if kind.contains("plain-text") || kind.contains("utf8") {
                match item.string {
                    Some(s) => DispatchValue::Text(s),
                    None => DispatchValue::Object(0),
                }
            } else if kind.contains("url") {
                if item.url.is_empty() {
                    DispatchValue::Object(0)
                } else {
                    DispatchValue::Text(item.url)
                }
            } else {
                DispatchValue::Data(item.data.get(&kind).cloned().unwrap_or_default())
            }
        }
        "setValue:forPasteboardType:" => {
            let kind = text_arg(args, 1);
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                if p.items.is_empty() {
                    p.items.push(PasteboardItem::default());
                }
                match args.first() {
                    Some(DispatchArg::Text(t)) => {
                        if kind.contains("url") {
                            p.items[0].url = t.clone();
                        } else {
                            p.items[0].string = Some(t.clone());
                        }
                    }
                    Some(DispatchArg::Data(d)) => {
                        p.items[0].data.insert(kind, d.clone());
                    }
                    Some(DispatchArg::Object(o)) => {
                        p.items[0].image = *o;
                    }
                    _ => {}
                }
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "pasteboardTypes" => {
            let mut types = Vec::new();
            if let Some(p) = rt.wave2.pasteboards.get(&handle) {
                for item in &p.items {
                    if item.string.is_some() {
                        types.push("public.utf8-plain-text".to_string());
                    }
                    if item.image != 0 {
                        types.push("public.png".to_string());
                    }
                    if !item.url.is_empty() {
                        types.push("public.url".to_string());
                    }
                    for key in item.data.keys() {
                        types.push(key.clone());
                    }
                }
            }
            types.sort();
            types.dedup();
            DispatchValue::Texts(types)
        }
        "containsPasteboardTypes:" => {
            let wanted = texts_arg(args, 0);
            let have = rt
                .wave2
                .pasteboards
                .get(&handle)
                .map(|p| {
                    p.items.iter().any(|i| {
                        i.string.is_some() || i.image != 0 || !i.url.is_empty() || !i.data.is_empty()
                    })
                })
                .unwrap_or(false);
            dv_int(i64::from(have && !wanted.is_empty()))
        }
        "items" => {
            let count = rt
                .wave2
                .pasteboards
                .get(&handle)
                .map(|p| p.items.len())
                .unwrap_or(0);
            DispatchValue::Objects((0..count).map(|i| i as u64).collect())
        }
        "setItems:" => {
            let count = objects_arg(args, 0).len();
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                p.items = (0..count).map(|_| PasteboardItem::default()).collect();
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        "addItems:" => {
            let count = objects_arg(args, 0).len();
            if let Some(p) = rt.wave2.pasteboards.get_mut(&handle) {
                for _ in 0..count {
                    p.items.push(PasteboardItem::default());
                }
                p.change_count += 1;
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}


// ---------------------------------------------------------------
// Gestures
// ---------------------------------------------------------------

fn gesture_key(handle: u64) -> GestureId {
    GestureId(handle as u32)
}

/// Attach a gesture recognizer to a view.
pub fn attach_gesture(rt: &mut UIKitRuntime, view: ViewId, gesture: u64) -> Result<(), UIKitError> {
    let key = gesture_key(gesture);
    rt.wave2.gesture_ext.entry(key).or_insert_with(GestureExt::default);
    if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
        ext.view_handle = view.0 as u64;
    }
    if let Some(state) = rt.gestures.get_mut(&key) {
        state.view = view;
    }
    let ext = rt.view_ext_mut(view);
    if !ext.gestures.contains(&gesture) {
        ext.gestures.push(gesture);
    }
    Ok(())
}

/// Detach a gesture recognizer from a view.
pub fn detach_gesture(rt: &mut UIKitRuntime, view: ViewId, gesture: u64) {
    rt.view_ext_mut(view).gestures.retain(|g| *g != gesture);
    if let Some(ext) = rt.wave2.gesture_ext.get_mut(&gesture_key(gesture)) {
        if ext.view_handle == view.0 as u64 {
            ext.view_handle = 0;
        }
        ext.state = 0;
    }
}

fn gesture_class(rt: &UIKitRuntime, handle: u64) -> String {
    rt.wave2
        .aux_class
        .get(&handle)
        .cloned()
        .unwrap_or_else(|| "UIGestureRecognizer".to_string())
}

fn fire_gesture(rt: &mut UIKitRuntime, handle: u64) {
    let key = gesture_key(handle);
    // Snapshot the firing state first: discrete recognizers
    // reset to possible right after firing, and the bridge
    // syncs guest state from this snapshot at drain time.
    if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
        // Continuous recognizers track internally as
        // changed (2); the first fire of a sequence is
        // delivered as began (1), as in UIKit.
        ext.fired_state = if ext.state == 2 && !ext.begun_fired {
            1
        } else {
            ext.state
        };
        if ext.state == 1 || ext.state == 2 {
            ext.begun_fired = true;
        }
        ext.fired_translation = ext.translation;
        ext.fired_velocity = ext.velocity;
        ext.fired_scale = ext.scale;
        ext.fired_rotation = ext.rotation;
        ext.fired_scale_velocity = ext.scale_velocity;
        ext.fired_rotation_velocity = ext.rotation_velocity;
        ext.fired_location = ext.location;
        ext.fired_touch_count = ext.touch_count;
    }
    rt.wave2.pending_events.push(Wave2Event::GestureFired { gesture: key });
    let targets = rt
        .wave2
        .gesture_ext
        .get(&key)
        .map(|e| e.targets.clone())
        .unwrap_or_default();
    for (target, action) in targets {
        if target.id != 0 && !action.is_empty() {
            rt.wave2.pending_events.push(Wave2Event::Action {
                sender: ViewId(handle as u32),
                target: target.id,
                action,
            });
        }
    }
}

/// Touch began on a view: arm its gesture recognizers.
pub fn gesture_touch_began(rt: &mut UIKitRuntime, view: ViewId, point: CGPoint, ms: u64) {
    let gestures = rt.view_ext(view).gestures.clone();
    let view_frame = rt.view(view).map(|v| v.frame).unwrap_or_default();
    for handle in gestures {
        let key = gesture_key(handle);
        let class = gesture_class(rt, handle);
        let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) else {
            continue;
        };
        if !ext.enabled {
            continue;
        }
        ext.touch_count += 1;
        ext.location = (point.x, point.y);
        ext.last_location = (point.x, point.y);
        ext.start_location = (point.x, point.y);
        ext.start_ms = ms;
        ext.last_ms = ms;
        ext.translation = (0.0, 0.0);
        ext.velocity = (0.0, 0.0);
        ext.begun_fired = false;
        if class == "UIPanGestureRecognizer" {
            ext.state = 1;
        }
        if class == "UIScreenEdgePanGestureRecognizer" {
            // Arm only when the touch starts within 20 pt of
            // a configured edge (edges: 1 top, 2 left,
            // 4 bottom, 8 right).
            let near = (ext.edges & 2 != 0 && point.x <= 20.0)
                || (ext.edges & 8 != 0 && point.x >= view_frame.width() - 20.0)
                || (ext.edges & 1 != 0 && point.y <= 20.0)
                || (ext.edges & 4 != 0 && point.y >= view_frame.height() - 20.0);
            if near {
                ext.state = 1;
            }
        }
        if class == "UILongPressGestureRecognizer" {
            ext.state = 1;
        }
    }
}

/// Touch moved: pan/swipe tracking, long-press cancel.
pub fn gesture_touch_moved(rt: &mut UIKitRuntime, view: ViewId, point: CGPoint, ms: u64) {
    let gestures = rt.view_ext(view).gestures.clone();
    for handle in gestures {
        let key = gesture_key(handle);
        let class = gesture_class(rt, handle);
        let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) else {
            continue;
        };
        if !ext.enabled || ext.touch_count == 0 {
            continue;
        }
        let dt = (ms.saturating_sub(ext.last_ms)) as f32 / 1000.0;
        if dt > 0.0 {
            ext.velocity = (
                (point.x - ext.last_location.0) / dt,
                (point.y - ext.last_location.1) / dt,
            );
        }
        ext.last_location = (point.x, point.y);
        ext.location = (point.x, point.y);
        ext.last_ms = ms;
        let dx = point.x - ext.start_location.0;
        let dy = point.y - ext.start_location.1;
        match class.as_str() {
            "UIPanGestureRecognizer" | "UIScreenEdgePanGestureRecognizer" => {
                ext.translation = (dx, dy);
                if ext.state == 1 && (dx.abs() > 4.0 || dy.abs() > 4.0) {
                    ext.state = 2;
                }
                if ext.state == 2 {
                    fire_gesture(rt, handle);
                }
            }
            "UILongPressGestureRecognizer" => {
                if ext.state == 1 && (dx * dx + dy * dy).sqrt() > ext.allowable_movement {
                    ext.state = 5;
                }
            }
            "UISwipeGestureRecognizer" => {
                ext.translation = (dx, dy);
            }
            _ => {}
        }
    }
}

/// Touch ended: taps, swipes, long presses resolve.
pub fn gesture_touch_ended(rt: &mut UIKitRuntime, view: ViewId, point: CGPoint, ms: u64, cancelled: bool) {
    let gestures = rt.view_ext(view).gestures.clone();
    for handle in gestures {
        let key = gesture_key(handle);
        let class = gesture_class(rt, handle);
        let taps_required = rt.gestures.get(&key).map(|g| g.taps_required).unwrap_or(1);
        let should_fire = {
            let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) else {
                continue;
            };
            if !ext.enabled {
                continue;
            }
            ext.touch_count = ext.touch_count.saturating_sub(1);
            ext.location = (point.x, point.y);
            let dx = point.x - ext.start_location.0;
            let dy = point.y - ext.start_location.1;
            let distance = (dx * dx + dy * dy).sqrt();
            let duration = ms.saturating_sub(ext.start_ms);
            let mut fire = false;
            match class.as_str() {
                "UITapGestureRecognizer" => {
                    ext.last_tap_ms = ms;
                    if !cancelled && distance < 20.0 && duration < 500 {
                        ext.tap_count += 1;
                        if ext.tap_count >= taps_required {
                            ext.state = 3;
                            ext.tap_count = 0;
                            fire = true;
                        }
                    }
                }
                "UILongPressGestureRecognizer" => {
                    if ext.state == 2 {
                        ext.state = if cancelled { 5 } else { 3 };
                        fire = true;
                    } else if ext.state == 1 {
                        ext.state = if cancelled { 5 } else { 4 };
                    }
                }
                "UIPanGestureRecognizer" | "UIScreenEdgePanGestureRecognizer" => {
                    if ext.state == 2 {
                        ext.state = if cancelled { 5 } else { 3 };
                        fire = true;
                    } else {
                        ext.state = 0;
                    }
                }
                "UISwipeGestureRecognizer" => {
                    if !cancelled && distance > 40.0 {
                        let direction = ext.direction;
                        let matched = if direction & 1 != 0 && dx > 40.0 && dx.abs() > dy.abs() {
                            true
                        } else if direction & 2 != 0 && dx < -40.0 && dx.abs() > dy.abs() {
                            true
                        } else if direction & 4 != 0 && dy < -40.0 && dy.abs() > dx.abs() {
                            true
                        } else {
                            direction & 8 != 0 && dy > 40.0 && dy.abs() > dx.abs()
                        };
                        if matched {
                            ext.state = 3;
                            fire = true;
                        }
                    }
                }
                "UIPinchGestureRecognizer" | "UIRotationGestureRecognizer" => {
                    if ext.state == 2 {
                        ext.state = if cancelled { 5 } else { 3 };
                        fire = true;
                    }
                }
                _ => {}
            }
            fire
        };
        // Failure requirements: a recognizer that must wait
        // for another to fail defers its fire until the
        // double-tap window closes (gesture_tick releases
        // it), and fails outright if the blocker recognizes.
        let mut fire_now = should_fire;
        if should_fire {
            let blockers: Vec<u64> = rt
                .wave2
                .gesture_ext
                .get(&key)
                .map(|ext| {
                    ext.fail_requirements
                        .iter()
                        .copied()
                        .filter(|other| {
                            rt.wave2
                                .gesture_ext
                                .get(&gesture_key(*other))
                                .map(|o| o.view_handle == ext.view_handle && o.enabled)
                                .unwrap_or(false)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if !blockers.is_empty() {
                fire_now = false;
                rt.wave2.pending_tap_failures.push((key, ms));
            }
        }
        if fire_now {
            fire_gesture(rt, handle);
            // This recognition fails every pending tap that
            // was waiting on it.
            let mut kept = Vec::new();
            for (pending, at) in rt.wave2.pending_tap_failures.drain(..) {
                let waits = rt
                    .wave2
                    .gesture_ext
                    .get(&pending)
                    .map(|ext| {
                        ext.fail_requirements
                            .iter()
                            .any(|h| gesture_key(*h) == key)
                    })
                    .unwrap_or(false);
                if waits {
                    if let Some(ext) = rt.wave2.gesture_ext.get_mut(&pending) {
                        ext.state = 5;
                    }
                } else {
                    kept.push((pending, at));
                }
            }
            rt.wave2.pending_tap_failures = kept;
        }
        // A deferred tap keeps state 3 until gesture_tick
        // releases or fails it.
        let deferred = rt
            .wave2
            .pending_tap_failures
            .iter()
            .any(|(pending, _)| *pending == key);
        if !deferred {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                if ext.state == 3 || ext.state == 4 || ext.state == 5 {
                    ext.state = 0;
                    ext.begun_fired = false;
                }
            }
        }
    }
}

/// Long-press timer check (bridge calls on its clock ticks).
pub fn gesture_tick(rt: &mut UIKitRuntime, ms: u64) {
    // Deferred taps fire once the 350 ms double-tap window
    // closes without their blocker recognizing; stale
    // multi-tap counts expire on the same window.
    let mut kept = Vec::new();
    let pending_taps = std::mem::take(&mut rt.wave2.pending_tap_failures);
    for (pending, at) in pending_taps {
        if ms.saturating_sub(at) >= 350 {
            let waiting = rt
                .wave2
                .gesture_ext
                .get(&pending)
                .map(|ext| ext.state == 3)
                .unwrap_or(false);
            if waiting {
                fire_gesture(rt, pending.0 as u64);
                if let Some(ext) = rt.wave2.gesture_ext.get_mut(&pending) {
                    ext.state = 0;
                }
            }
        } else {
            kept.push((pending, at));
        }
    }
    rt.wave2.pending_tap_failures = kept;
    let stale: Vec<GestureId> = rt
        .wave2
        .gesture_ext
        .iter()
        .filter(|(_, e)| e.tap_count > 0 && ms.saturating_sub(e.last_tap_ms) >= 350)
        .map(|(id, _)| *id)
        .collect();
    for id in stale {
        if let Some(ext) = rt.wave2.gesture_ext.get_mut(&id) {
            ext.tap_count = 0;
        }
    }
    let handles: Vec<u64> = rt
        .wave2
        .gesture_ext
        .iter()
        .filter(|(_, e)| e.state == 1 && e.view_handle != 0)
        .map(|(id, _)| id.0 as u64)
        .collect();
    for handle in handles {
        let key = gesture_key(handle);
        let class = gesture_class(rt, handle);
        if class != "UILongPressGestureRecognizer" {
            continue;
        }
        let fire = rt
            .wave2
            .gesture_ext
            .get(&key)
            .map(|e| {
                e.state == 1 && ms.saturating_sub(e.start_ms) >= (e.minimum_press_duration * 1000.0) as u64
            })
            .unwrap_or(false);
        if fire {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.state = 2;
            }
            fire_gesture(rt, handle);
        }
    }
}

/// Two-touch pinch/rotation update.
pub fn gesture_two_touch(rt: &mut UIKitRuntime, view: ViewId, scale: f64, rotation: f64) {
    let gestures = rt.view_ext(view).gestures.clone();
    for handle in gestures {
        let key = gesture_key(handle);
        let class = gesture_class(rt, handle);
        let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) else {
            continue;
        };
        match class.as_str() {
            "UIPinchGestureRecognizer" => {
                ext.scale_velocity = scale - ext.scale;
                ext.scale = scale;
                ext.state = 2;
                fire_gesture(rt, handle);
            }
            "UIRotationGestureRecognizer" => {
                ext.rotation_velocity = rotation - ext.rotation;
                ext.rotation = rotation;
                ext.state = 2;
                fire_gesture(rt, handle);
            }
            _ => {}
        }
    }
}

fn gesture_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let key = gesture_key(handle);
    rt.wave2.gesture_ext.entry(key).or_insert_with(GestureExt::default);
    let class = gesture_class(rt, handle);
    let result = match selector {
        "initWithTarget:action:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.targets = vec![(ref_arg(args, 0), text_arg(args, 1))];
            }
            DispatchValue::Object(handle)
        }
        "addTarget:action:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.targets.push((ref_arg(args, 0), text_arg(args, 1)));
            }
            DispatchValue::Void
        }
        "removeTarget:action:" => {
            let target = ref_arg(args, 0);
            let action = text_arg(args, 1);
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.targets.retain(|(t, a)| {
                    !(t.id == target.id && (action.is_empty() || *a == action))
                });
            }
            DispatchValue::Void
        }
        "state" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.state).unwrap_or(0),
        ),
        "view" => DispatchValue::Object(
            rt.wave2.gesture_ext.get(&key).map(|e| e.view_handle).unwrap_or(0),
        ),
        "delegate" => ref_value(
            rt.wave2.gesture_ext.get(&key).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isEnabled" => dv_int(i64::from(
            rt.wave2.gesture_ext.get(&key).map(|e| e.enabled).unwrap_or(true),
        )),
        "setEnabled:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.enabled = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "cancelsTouchesInView" => dv_int(i64::from(
            rt.wave2.gesture_ext.get(&key).map(|e| e.cancels_touches).unwrap_or(true),
        )),
        "setCancelsTouchesInView:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.cancels_touches = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delaysTouchesBegan" => dv_int(i64::from(
            rt.wave2.gesture_ext.get(&key).map(|e| e.delays_began).unwrap_or(false),
        )),
        "setDelaysTouchesBegan:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.delays_began = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delaysTouchesEnded" => dv_int(i64::from(
            rt.wave2.gesture_ext.get(&key).map(|e| e.delays_ended).unwrap_or(true),
        )),
        "setDelaysTouchesEnded:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.delays_ended = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "requiresExclusiveTouchType" => dv_int(i64::from(
            rt.wave2.gesture_ext.get(&key).map(|e| e.requires_exclusive).unwrap_or(false),
        )),
        "setRequiresExclusiveTouchType:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.requires_exclusive = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "name" => {
            let name = rt.wave2.gesture_ext.get(&key).map(|e| e.name.clone()).unwrap_or_default();
            if name.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(name)
            }
        }
        "setName:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.name = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "locationInView:" => {
            let view = object_arg(args, 0);
            let (x, y) = rt
                .wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.location)
                .unwrap_or((0.0, 0.0));
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), CGPoint::new(x, y)))
            } else {
                DispatchValue::Point(CGPoint::new(x, y))
            }
        }
        "locationOfTouch:inView:" => {
            let view = object_arg(args, 1);
            let (x, y) = rt
                .wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.location)
                .unwrap_or((0.0, 0.0));
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), CGPoint::new(x, y)))
            } else {
                DispatchValue::Point(CGPoint::new(x, y))
            }
        }
        "numberOfTouches" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.touch_count as i64).unwrap_or(0),
        ),
        "requireGestureRecognizerToFail:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.fail_requirements.push(object_arg(args, 0));
            }
            DispatchValue::Void
        }
        "canPreventGestureRecognizer:" => dv_int(1),
        "canBePreventedByGestureRecognizer:" => dv_int(1),
        "shouldRequireFailureOfGestureRecognizer:" => dv_int(0),
        "shouldBeRequiredToFailByGestureRecognizer:" => dv_int(0),
        "allowedTouchTypes" => DispatchValue::Objects(
            rt.wave2
                .gesture_ext
                .get(&gesture_key(handle))
                .map(|e| e.allowed_touch_types.iter().map(|t| *t as u64).collect())
                .unwrap_or_else(|| vec![0]),
        ),
        "setAllowedTouchTypes:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&gesture_key(handle)) {
                ext.allowed_touch_types = objects_arg(args, 0).iter().map(|t| *t as i64).collect();
            }
            DispatchValue::Void
        }
        "allowedPressTypes" => DispatchValue::Objects(
            rt.wave2
                .gesture_ext
                .get(&gesture_key(handle))
                .map(|e| e.allowed_press_types.iter().map(|t| *t as u64).collect())
                .unwrap_or_default(),
        ),
        "setAllowedPressTypes:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&gesture_key(handle)) {
                ext.allowed_press_types = objects_arg(args, 0).iter().map(|t| *t as i64).collect();
            }
            DispatchValue::Void
        }
        "reset" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.state = 0;
                ext.touch_count = 0;
                ext.tap_count = 0;
            }
            DispatchValue::Void
        }
        "numberOfTapsRequired" => dv_int(
            rt.gestures.get(&key).map(|g| g.taps_required as i64).unwrap_or(1),
        ),
        "setNumberOfTapsRequired:" => {
            if let Some(state) = rt.gestures.get_mut(&key) {
                state.taps_required = int_arg(args, 0).max(1) as u32;
            }
            DispatchValue::Void
        }
        "numberOfTouchesRequired" => dv_int(
            rt.wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.number_of_touches_required)
                .unwrap_or(1),
        ),
        "setNumberOfTouchesRequired:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.number_of_touches_required = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "buttonMask" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.button_mask as i64).unwrap_or(0),
        ),
        "setButtonMask:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.button_mask = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "translationInView:" => {
            let (x, y) = rt
                .wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.translation)
                .unwrap_or((0.0, 0.0));
            DispatchValue::Point(CGPoint::new(x, y))
        }
        "setTranslation:inView:" => {
            let point = point_arg(args, 0);
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.translation = (point.x, point.y);
                ext.start_location = (ext.location.0 - point.x, ext.location.1 - point.y);
            }
            DispatchValue::Void
        }
        "velocityInView:" => {
            let (x, y) = rt
                .wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.velocity)
                .unwrap_or((0.0, 0.0));
            DispatchValue::Point(CGPoint::new(x, y))
        }
        "minimumNumberOfTouches" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.minimum_touches).unwrap_or(1),
        ),
        "setMinimumNumberOfTouches:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.minimum_touches = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "maximumNumberOfTouches" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.maximum_touches).unwrap_or(0),
        ),
        "setMaximumNumberOfTouches:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.maximum_touches = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "direction" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.direction as i64).unwrap_or(1),
        ),
        "setDirection:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.direction = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "minimumPressDuration" => DispatchValue::Double(
            rt.wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.minimum_press_duration)
                .unwrap_or(0.5),
        ),
        "setMinimumPressDuration:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.minimum_press_duration = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "allowableMovement" => DispatchValue::Double(
            rt.wave2
                .gesture_ext
                .get(&key)
                .map(|e| e.allowable_movement)
                .unwrap_or(10.0) as f64,
        ),
        "setAllowableMovement:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.allowable_movement = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "scale" => DispatchValue::Double(
            rt.wave2.gesture_ext.get(&key).map(|e| e.scale).unwrap_or(1.0),
        ),
        "setScale:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.scale = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "rotation" => DispatchValue::Double(
            rt.wave2.gesture_ext.get(&key).map(|e| e.rotation).unwrap_or(0.0),
        ),
        "setRotation:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.rotation = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "velocity" => {
            let value = if class == "UIRotationGestureRecognizer" {
                rt.wave2.gesture_ext.get(&key).map(|e| e.velocity.0 as f64).unwrap_or(0.0)
            } else {
                rt.wave2.gesture_ext.get(&key).map(|e| e.velocity.0 as f64).unwrap_or(0.0)
            };
            DispatchValue::Double(value)
        }
        "edges" => dv_int(
            rt.wave2.gesture_ext.get(&key).map(|e| e.edges as i64).unwrap_or(0),
        ),
        "setEdges:" => {
            if let Some(ext) = rt.wave2.gesture_ext.get_mut(&key) {
                ext.edges = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Menus, actions, commands
// ---------------------------------------------------------------

fn menu_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTitle:image:identifier:options:children:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.kind = 1;
                menu.title = text_arg(args, 0);
                menu.image = object_arg(args, 1);
                menu.identifier = text_arg(args, 2);
                menu.options = int_arg(args, 3) as u64;
                menu.children = objects_arg(args, 4);
            }
            DispatchValue::Object(handle)
        }
        "initWithTitle:image:identifier:handler:" => {
            if let Some(action) = rt.wave2.menu_elements.get_mut(&handle) {
                action.kind = 0;
                action.title = text_arg(args, 0);
                action.image = object_arg(args, 1);
                action.identifier = text_arg(args, 2);
                action.handler_block = object_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "initWithTitle:subtitle:image:identifier:attributes:state:handler:" => {
            if let Some(action) = rt.wave2.menu_elements.get_mut(&handle) {
                action.kind = 0;
                action.title = text_arg(args, 0);
                action.subtitle = text_arg(args, 1);
                action.image = object_arg(args, 2);
                action.identifier = text_arg(args, 3);
                action.attributes = int_arg(args, 4) as u64;
                action.state = int_arg(args, 5);
                action.handler_block = object_arg(args, 6);
            }
            DispatchValue::Object(handle)
        }
        "initWithTitle:image:action:propertyList:" => {
            if let Some(command) = rt.wave2.menu_elements.get_mut(&handle) {
                command.kind = 3;
                command.title = text_arg(args, 0);
                command.image = object_arg(args, 1);
                command.action = text_arg(args, 2);
            }
            DispatchValue::Object(handle)
        }
        "initWithInput:modifierFlags:action:" => {
            if let Some(command) = rt.wave2.menu_elements.get_mut(&handle) {
                command.kind = 4;
                command.input = text_arg(args, 0);
                command.modifier_flags = int_arg(args, 1) as u64;
                command.action = text_arg(args, 2);
            }
            DispatchValue::Object(handle)
        }
        "initWithTitle:input:modifierFlags:action:" => {
            if let Some(command) = rt.wave2.menu_elements.get_mut(&handle) {
                command.kind = 4;
                command.title = text_arg(args, 0);
                command.input = text_arg(args, 1);
                command.modifier_flags = int_arg(args, 2) as u64;
                command.action = text_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "initWithElementProvider:" => {
            if let Some(deferred) = rt.wave2.menu_elements.get_mut(&handle) {
                deferred.kind = 2;
                deferred.provider_block = object_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithIdentifier:previewProvider:actionProvider:" => {
            if let Some(config) = rt.wave2.menu_elements.get_mut(&handle) {
                config.kind = 5;
                config.identifier = text_arg(args, 0);
                config.provider_block = object_arg(args, 1);
                config.handler_block = object_arg(args, 2);
            }
            DispatchValue::Object(handle)
        }
        "title" => {
            let title = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.title.clone())
                .unwrap_or_default();
            DispatchValue::Text(title)
        }
        "setTitle:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "subtitle" => {
            let subtitle = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.subtitle.clone())
                .unwrap_or_default();
            if subtitle.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(subtitle)
            }
        }
        "setSubtitle:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.subtitle = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "image" => DispatchValue::Object(
            rt.wave2.menu_elements.get(&handle).map(|m| m.image).unwrap_or(0),
        ),
        "setImage:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "identifier" => {
            let identifier = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "attributes" => dv_int(
            rt.wave2.menu_elements.get(&handle).map(|m| m.attributes as i64).unwrap_or(0),
        ),
        "setAttributes:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.attributes = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "state" => dv_int(
            rt.wave2.menu_elements.get(&handle).map(|m| m.state).unwrap_or(0),
        ),
        "setState:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.state = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "children" => DispatchValue::Objects(
            rt.wave2.menu_elements.get(&handle).map(|m| m.children.clone()).unwrap_or_default(),
        ),
        "setChildren:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.children = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setIdentifier:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.identifier = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "options" => dv_int(
            rt.wave2.menu_elements.get(&handle).map(|m| m.options as i64).unwrap_or(0),
        ),
        "setOptions:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.options = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "initWithHandler:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.kind = 0;
                menu.handler_block = object_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "setHandler:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.handler_block = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "elementProvider" => DispatchValue::Object(
            rt.wave2.menu_elements.get(&handle).map(|m| m.provider_block).unwrap_or(0),
        ),
        "setElementProvider:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.provider_block = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAction:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.action = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setInput:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.input = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setModifierFlags:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.modifier_flags = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "previewProvider" => DispatchValue::Object(
            rt.wave2.menu_elements.get(&handle).map(|m| m.provider_block).unwrap_or(0),
        ),
        "actionProvider" => DispatchValue::Object(
            rt.wave2.menu_elements.get(&handle).map(|m| m.handler_block).unwrap_or(0),
        ),
        "action" => {
            let action = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.action.clone())
                .unwrap_or_default();
            if action.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(action)
            }
        }
        "input" => {
            let input = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.input.clone())
                .unwrap_or_default();
            if input.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(input)
            }
        }
        "modifierFlags" => dv_int(
            rt.wave2.menu_elements.get(&handle).map(|m| m.modifier_flags as i64).unwrap_or(0),
        ),
        "discoverabilityTitle" => {
            let title = rt
                .wave2
                .menu_elements
                .get(&handle)
                .map(|m| m.discoverability.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setDiscoverabilityTitle:" => {
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.discoverability = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "alternates" => DispatchValue::Objects(Vec::new()),
        "wantsPriorityOverSystemBehavior" => dv_int(0),
        "setWantsPriorityOverSystemBehavior:" => DispatchValue::Void,
        "handler" => DispatchValue::Object(
            rt.wave2.menu_elements.get(&handle).map(|m| m.handler_block).unwrap_or(0),
        ),
        "performWithSender:target:" => {
            let menu = rt.wave2.menu_elements.get(&handle).cloned().unwrap_or_default();
            let sender = object_arg(args, 0);
            let target = ref_arg(args, 1);
            if menu.handler_block != 0 {
                rt.wave2.pending_events.push(Wave2Event::MenuActionChosen { action: handle });
            } else if !menu.action.is_empty() {
                let target_id = if target.id != 0 {
                    target.id
                } else {
                    rt.target_for_action(sender, &menu.action)
                };
                if target_id != 0 {
                    rt.wave2.pending_events.push(Wave2Event::Action {
                        sender: ViewId(sender as u32),
                        target: target_id,
                        action: menu.action.clone(),
                    });
                }
            }
            DispatchValue::Void
        }
        "menuByReplacingChildren:" => {
            let copy = rt.alloc_aux("UIMenu");
            let mut state = rt.wave2.menu_elements.get(&handle).cloned().unwrap_or_default();
            state.children = objects_arg(args, 0);
            rt.wave2.menu_elements.insert(copy, state);
            DispatchValue::Object(copy)
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Scenes and coordinate spaces
// ---------------------------------------------------------------

/// The default window scene, created on demand.
pub fn default_scene(rt: &mut UIKitRuntime) -> u64 {
    if rt.wave2.default_scene != 0 {
        return rt.wave2.default_scene;
    }
    let handle = rt.alloc_aux("UIWindowScene");
    let windows: Vec<u64> = rt.windows.keys().map(|w| w.0 as u64).collect();
    let session = rt.alloc_aux("UISceneSession");
    rt.wave2.scenes.insert(
        handle,
        SceneState {
            activation_state: 0,
            windows,
            session,
            ..Default::default()
        },
    );
    rt.wave2.default_scene = handle;
    handle
}

/// A coordinate space object for a view/window/screen.
pub fn coordinate_space_for(rt: &mut UIKitRuntime, object: u64) -> u64 {
    if let Some(space) = rt
        .wave2
        .coordinate_spaces
        .iter()
        .find(|(_, owner)| **owner == object)
        .map(|(space, _)| *space)
    {
        return space;
    }
    let space = rt.alloc_aux("UICoordinateSpace");
    rt.wave2.coordinate_spaces.insert(space, object);
    space
}

fn space_bounds(rt: &UIKitRuntime, space: u64) -> CGRect {
    let owner = rt.wave2.coordinate_spaces.get(&space).copied().unwrap_or(0);
    if owner == MAIN_SCREEN_HANDLE || owner == 0 {
        return main_screen_bounds();
    }
    let view = ViewId(owner as u32);
    if rt.windows.contains_key(&WindowId(owner as u32)) {
        return rt
            .windows
            .get(&WindowId(owner as u32))
            .map(|w| CGRect::new(0.0, 0.0, w.frame.size.width, w.frame.size.height))
            .unwrap_or(main_screen_bounds());
    }
    rt.views
        .get(&view)
        .map(|v| v.bounds())
        .unwrap_or(main_screen_bounds())
}

fn space_convert(rt: &UIKitRuntime, space: u64, point: CGPoint, to: bool) -> CGPoint {
    let owner = rt.wave2.coordinate_spaces.get(&space).copied().unwrap_or(0);
    if owner == MAIN_SCREEN_HANDLE || owner == 0 {
        return point;
    }
    let view = ViewId(owner as u32);
    if !rt.views.contains_key(&view) {
        return point;
    }
    if to {
        rt.point_to_window(view, point)
    } else {
        rt.point_from_window(view, point)
    }
}

fn scene_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "activationState" => dv_int(
            rt.wave2.scenes.get(&handle).map(|s| s.activation_state).unwrap_or(0),
        ),
        "session" => DispatchValue::Object(
            rt.wave2.scenes.get(&handle).map(|s| s.session).unwrap_or(0),
        ),
        "delegate" => ref_value(
            rt.wave2.scenes.get(&handle).map(|s| s.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(scene) = rt.wave2.scenes.get_mut(&handle) {
                scene.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "title" => {
            let title = rt.wave2.scenes.get(&handle).map(|s| s.title.clone()).unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setTitle:" => {
            if let Some(scene) = rt.wave2.scenes.get_mut(&handle) {
                scene.title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "subtitle" => {
            let subtitle = rt
                .wave2
                .scenes
                .get(&handle)
                .map(|s| s.subtitle.clone())
                .unwrap_or_default();
            if subtitle.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(subtitle)
            }
        }
        "setSubtitle:" => {
            if let Some(scene) = rt.wave2.scenes.get_mut(&handle) {
                scene.subtitle = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "windows" => DispatchValue::Objects(
            rt.wave2.scenes.get(&handle).map(|s| s.windows.clone()).unwrap_or_default(),
        ),
        "keyWindow" => DispatchValue::Object(rt.wave2.key_window),
        "interfaceOrientation" => dv_int(
            rt.wave2.scenes.get(&handle).map(|s| s.interface_orientation).unwrap_or(1),
        ),
        "traitCollection" => DispatchValue::Object(current_traits(rt)),
        "screen" => DispatchValue::Object(MAIN_SCREEN_HANDLE),
        "coordinateSpace" => DispatchValue::Object(coordinate_space_for(rt, MAIN_SCREEN_HANDLE)),
        "fixedCoordinateSpace" => DispatchValue::Object(coordinate_space_for(rt, MAIN_SCREEN_HANDLE)),
        "sizeRestrictions" => DispatchValue::Object(
            rt.wave2.scenes.get(&handle).map(|s| s.size_restrictions).unwrap_or(0),
        ),
        "windowingBehaviors" => DispatchValue::Object(
            rt.wave2.scenes.get(&handle).map(|s| s.windowing_behaviors).unwrap_or(0),
        ),
        "requestGeometryUpdateWithPreferences:errorHandler:" => DispatchValue::Void,
        "scene" => {
            let found = rt
                .wave2
                .scenes
                .iter()
                .find(|(_, scene)| scene.session == handle)
                .map(|(h, _)| *h);
            match found {
                Some(scene) => DispatchValue::Object(scene),
                None => {
                    let scene = rt.alloc_aux("UIWindowScene");
                    rt.wave2.scenes.insert(
                        scene,
                        SceneState {
                            session: handle,
                            ..SceneState::default()
                        },
                    );
                    DispatchValue::Object(scene)
                }
            }
        }
        "role" => DispatchValue::Text("UIWindowSceneSessionRoleApplication".to_string()),
        "persistentIdentifier" => DispatchValue::Text(format!("scene-{handle}")),
        "configuration" => DispatchValue::Object(0),
        "userInfo" => DispatchValue::Object(0),
        "setUserInfo:" => DispatchValue::Void,
        "stateRestorationActivity" => DispatchValue::Object(0),
        "setStateRestorationActivity:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn space_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "bounds" => DispatchValue::Rect(space_bounds(rt, handle)),
        "convertPoint:toCoordinateSpace:" => {
            let point = point_arg(args, 0);
            let other = object_arg(args, 1);
            let window_point = space_convert(rt, handle, point, true);
            DispatchValue::Point(space_convert(rt, other, window_point, false))
        }
        "convertPoint:fromCoordinateSpace:" => {
            let point = point_arg(args, 0);
            let other = object_arg(args, 1);
            let window_point = space_convert(rt, other, point, true);
            DispatchValue::Point(space_convert(rt, handle, window_point, false))
        }
        "convertRect:toCoordinateSpace:" => {
            let rect = rect_arg(args, 0);
            let other = object_arg(args, 1);
            let origin = space_convert(
                rt,
                other,
                space_convert(rt, handle, rect.origin, true),
                false,
            );
            DispatchValue::Rect(CGRect::new(origin.x, origin.y, rect.size.width, rect.size.height))
        }
        "convertRect:fromCoordinateSpace:" => {
            let rect = rect_arg(args, 0);
            let other = object_arg(args, 1);
            let origin = space_convert(
                rt,
                handle,
                space_convert(rt, other, rect.origin, true),
                false,
            );
            DispatchValue::Rect(CGRect::new(origin.x, origin.y, rect.size.width, rect.size.height))
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Constraints, anchors, guides
// ---------------------------------------------------------------

fn anchor_owner(rt: &UIKitRuntime, handle: u64) -> Option<AnchorState> {
    rt.wave2.anchors.get(&handle).copied()
}

fn make_anchor(rt: &mut UIKitRuntime, owner: AnchorOwner, attribute: i64) -> u64 {
    let handle = rt.alloc_aux("NSLayoutAnchor");
    rt.wave2.anchors.insert(handle, AnchorState { owner, attribute });
    handle
}

fn make_constraint(rt: &mut UIKitRuntime, first: AnchorState, relation: i64, second: Option<AnchorState>, multiplier: f64, constant: f64) -> u64 {
    let handle = rt.alloc_aux("NSLayoutConstraint");
    rt.wave2.constraints.insert(
        handle,
        ConstraintState {
            first,
            relation,
            second,
            multiplier,
            constant,
            priority: 1000.0,
            active: false,
            identifier: String::new(),
        },
    );
    handle
}

fn anchor_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let anchor = anchor_owner(rt, handle)?;
    let result = match selector {
        "constraintEqualToAnchor:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 0, Some(other), 1.0, 0.0))
        }
        "constraintEqualToAnchor:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 0, Some(other), 1.0, float_arg(args, 1)))
        }
        "constraintEqualToAnchor:multiplier:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 0, Some(other), float_arg(args, 1), 0.0))
        }
        "constraintEqualToAnchor:multiplier:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(
                rt,
                anchor,
                0,
                Some(other),
                float_arg(args, 1),
                float_arg(args, 2),
            ))
        }
        "constraintGreaterThanOrEqualToAnchor:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 1, Some(other), 1.0, 0.0))
        }
        "constraintGreaterThanOrEqualToAnchor:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 1, Some(other), 1.0, float_arg(args, 1)))
        }
        "constraintGreaterThanOrEqualToAnchor:multiplier:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 1, Some(other), float_arg(args, 1), 0.0))
        }
        "constraintGreaterThanOrEqualToAnchor:multiplier:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(
                rt,
                anchor,
                1,
                Some(other),
                float_arg(args, 1),
                float_arg(args, 2),
            ))
        }
        "constraintLessThanOrEqualToAnchor:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, -1, Some(other), 1.0, 0.0))
        }
        "constraintLessThanOrEqualToAnchor:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, -1, Some(other), 1.0, float_arg(args, 1)))
        }
        "constraintLessThanOrEqualToAnchor:multiplier:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, -1, Some(other), float_arg(args, 1), 0.0))
        }
        "constraintLessThanOrEqualToAnchor:multiplier:constant:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(
                rt,
                anchor,
                -1,
                Some(other),
                float_arg(args, 1),
                float_arg(args, 2),
            ))
        }
        "constraintEqualToConstant:" => {
            DispatchValue::Object(make_constraint(rt, anchor, 0, None, 1.0, float_arg(args, 0)))
        }
        "constraintGreaterThanOrEqualToConstant:" => {
            DispatchValue::Object(make_constraint(rt, anchor, 1, None, 1.0, float_arg(args, 0)))
        }
        "constraintLessThanOrEqualToConstant:" => {
            DispatchValue::Object(make_constraint(rt, anchor, -1, None, 1.0, float_arg(args, 0)))
        }
        "anchorWithOffsetToAnchor:" => {
            let other = anchor_owner(rt, object_arg(args, 0)).unwrap_or(anchor);
            DispatchValue::Object(make_constraint(rt, anchor, 0, Some(other), 1.0, 0.0))
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn constraint_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithItem:attribute:relatedBy:toItem:attribute:multiplier:constant:" => {
            let first_item = object_arg(args, 0);
            let first_attr = int_arg(args, 1);
            let relation = int_arg(args, 2);
            let second_item = object_arg(args, 3);
            let second_attr = int_arg(args, 4);
            let multiplier = float_arg(args, 5);
            let constant = float_arg(args, 6);
            let first = AnchorState {
                owner: anchor_owner_for(rt, first_item),
                attribute: first_attr,
            };
            let second = if second_item != 0 {
                Some(AnchorState {
                    owner: anchor_owner_for(rt, second_item),
                    attribute: second_attr,
                })
            } else {
                None
            };
            rt.wave2.constraints.insert(
                handle,
                ConstraintState {
                    first,
                    relation,
                    second,
                    multiplier,
                    constant,
                    priority: 1000.0,
                    active: false,
                    identifier: String::new(),
                },
            );
            DispatchValue::Object(handle)
        }
        "firstItem" => {
            let owner = rt.wave2.constraints.get(&handle).map(|c| c.first.owner);
            DispatchValue::Object(owner.map(|o| owner_handle(o)).unwrap_or(0))
        }
        "firstAttribute" => dv_int(
            rt.wave2.constraints.get(&handle).map(|c| c.first.attribute).unwrap_or(0),
        ),
        "secondItem" => {
            let owner = rt
                .wave2
                .constraints
                .get(&handle)
                .and_then(|c| c.second.map(|s| s.owner));
            DispatchValue::Object(owner.map(|o| owner_handle(o)).unwrap_or(0))
        }
        "secondAttribute" => dv_int(
            rt.wave2
                .constraints
                .get(&handle)
                .and_then(|c| c.second.map(|s| s.attribute))
                .unwrap_or(0),
        ),
        "firstAnchor" => {
            let first = rt.wave2.constraints.get(&handle).map(|c| c.first);
            DispatchValue::Object(first.map(|a| make_anchor(rt, a.owner, a.attribute)).unwrap_or(0))
        }
        "secondAnchor" => {
            let second = rt.wave2.constraints.get(&handle).and_then(|c| c.second);
            DispatchValue::Object(second.map(|a| make_anchor(rt, a.owner, a.attribute)).unwrap_or(0))
        }
        "relation" => dv_int(
            rt.wave2.constraints.get(&handle).map(|c| c.relation).unwrap_or(0),
        ),
        "multiplier" => DispatchValue::Double(
            rt.wave2.constraints.get(&handle).map(|c| c.multiplier).unwrap_or(1.0),
        ),
        "constant" => DispatchValue::Double(
            rt.wave2.constraints.get(&handle).map(|c| c.constant).unwrap_or(0.0),
        ),
        "setConstant:" => {
            if let Some(c) = rt.wave2.constraints.get_mut(&handle) {
                c.constant = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "priority" => DispatchValue::Double(
            rt.wave2.constraints.get(&handle).map(|c| c.priority).unwrap_or(1000.0) as f64,
        ),
        "setPriority:" => {
            if let Some(c) = rt.wave2.constraints.get_mut(&handle) {
                c.priority = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "isActive" => dv_int(i64::from(
            rt.wave2.constraints.get(&handle).map(|c| c.active).unwrap_or(false),
        )),
        "setActive:" => {
            let active = bool_arg(args, 0);
            set_constraint_active(rt, handle, active);
            DispatchValue::Void
        }
        "identifier" => {
            let identifier = rt
                .wave2
                .constraints
                .get(&handle)
                .map(|c| c.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "setIdentifier:" => {
            if let Some(c) = rt.wave2.constraints.get_mut(&handle) {
                c.identifier = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "shouldBeArchived" => dv_int(0),
        "setShouldBeArchived:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn owner_handle(owner: AnchorOwner) -> u64 {
    match owner {
        AnchorOwner::View(v) => v.0 as u64,
        AnchorOwner::Guide(g) => g,
        AnchorOwner::Controller(c) => c.0 as u64,
    }
}

fn anchor_owner_for(rt: &UIKitRuntime, handle: u64) -> AnchorOwner {
    if rt.wave2.guides.contains_key(&handle) {
        AnchorOwner::Guide(handle)
    } else if rt.controllers.contains_key(&ControllerId(handle as u32)) {
        AnchorOwner::Controller(ControllerId(handle as u32))
    } else {
        AnchorOwner::View(ViewId(handle as u32))
    }
}

fn owner_view(rt: &UIKitRuntime, owner: AnchorOwner) -> Option<ViewId> {
    match owner {
        AnchorOwner::View(v) => Some(v),
        AnchorOwner::Guide(g) => rt.wave2.guides.get(&g).and_then(|s| s.owning_view),
        AnchorOwner::Controller(c) => rt.controllers.get(&c).and_then(|s| s.view),
    }
}

/// Activate/deactivate a constraint: registers it with the
/// common ancestor view so the layout solver sees it.
pub fn set_constraint_active(rt: &mut UIKitRuntime, handle: u64, active: bool) {
    let Some(constraint) = rt.wave2.constraints.get(&handle).cloned() else {
        return;
    };
    let host = match rt.common_ancestor(constraint.first.owner, constraint.second.map(|s| s.owner)) {
        Some(host) => host,
        None => match owner_view(rt, constraint.first.owner) {
            Some(a) => rt.views.get(&a).and_then(|v| v.superview).unwrap_or(a),
            None => return,
        },
    };
    rt.register_constraint(host, handle, active);
}

fn guide_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "owningView" => DispatchValue::Object(
            rt.wave2
                .guides
                .get(&handle)
                .and_then(|g| g.owning_view)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "identifier" => {
            let identifier = rt
                .wave2
                .guides
                .get(&handle)
                .map(|g| g.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "setIdentifier:" => {
            if let Some(g) = rt.wave2.guides.get_mut(&handle) {
                g.identifier = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "layoutFrame" => DispatchValue::Rect(
            rt.wave2.guides.get(&handle).map(|g| g.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)),
        ),
        "leftAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 1)),
        "rightAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 2)),
        "topAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 3)),
        "bottomAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 4)),
        "leadingAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 5)),
        "trailingAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 6)),
        "widthAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 7)),
        "heightAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 8)),
        "centerXAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 9)),
        "centerYAnchor" => DispatchValue::Object(make_anchor(rt, AnchorOwner::Guide(handle), 10)),
        _ => return None,
    };
    Some(Ok(result))
}


// ---------------------------------------------------------------
// Compositional layout objects
// ---------------------------------------------------------------

fn layout_object_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let object = rt.wave2.layout_objects.get(&handle).cloned()?;
    let result = match (&object, selector) {
        (LayoutObjectState::Dimension { value, .. }, "dimension") => DispatchValue::Double(*value as f64),
        (LayoutObjectState::Dimension { kind, .. }, "isAbsolute") => dv_int(i64::from(*kind == 0)),
        (LayoutObjectState::Dimension { kind, .. }, "isEstimated") => dv_int(i64::from(*kind == 2)),
        (LayoutObjectState::Dimension { kind, .. }, "isFractionalWidth") => dv_int(i64::from(*kind == 1)),
        (LayoutObjectState::Dimension { kind, .. }, "isFractionalHeight") => dv_int(i64::from(*kind == 3)),
        (LayoutObjectState::Size { width, .. }, "widthDimension") => DispatchValue::Object(*width),
        (LayoutObjectState::Size { height, .. }, "heightDimension") => DispatchValue::Object(*height),
        (LayoutObjectState::Item { size, .. }, "layoutSize") => DispatchValue::Object(*size),
        (LayoutObjectState::Item { insets, .. }, "contentInsets") => {
            DispatchValue::Insets(insets.0, insets.1, insets.2, insets.3)
        }
        (LayoutObjectState::Item { supplementary, .. }, "supplementaryItems") => {
            DispatchValue::Objects(supplementary.clone())
        }
        (LayoutObjectState::Group { size, .. }, "layoutSize") => DispatchValue::Object(*size),
        (LayoutObjectState::Group { items, .. }, "subitems") => DispatchValue::Objects(items.clone()),
        (LayoutObjectState::Group { insets, .. }, "contentInsets") => {
            DispatchValue::Insets(insets.0, insets.1, insets.2, insets.3)
        }
        (LayoutObjectState::Group { spacing, .. }, "interItemSpacing") => DispatchValue::Object(*spacing),
        (LayoutObjectState::Section { group, .. }, "group") => DispatchValue::Object(*group),
        (LayoutObjectState::Section { insets, .. }, "contentInsets") => {
            DispatchValue::Insets(insets.0, insets.1, insets.2, insets.3)
        }
        (LayoutObjectState::Section { spacing, .. }, "interGroupSpacing") => {
            DispatchValue::Double(*spacing as f64)
        }
        (LayoutObjectState::Section { orthogonal, .. }, "orthogonalScrollingBehavior") => dv_int(*orthogonal),
        (LayoutObjectState::Section { supplementary, .. }, "boundarySupplementaryItems") => {
            DispatchValue::Objects(supplementary.clone())
        }
        (LayoutObjectState::Section { decoration, .. }, "decorationItems") => {
            DispatchValue::Objects(decoration.clone())
        }
        (LayoutObjectState::Supplementary { size, .. }, "layoutSize") => DispatchValue::Object(*size),
        (LayoutObjectState::Supplementary { kind, .. }, "elementKind") => DispatchValue::Text(kind.clone()),
        (LayoutObjectState::Supplementary { alignment, .. }, "alignment") => dv_int(*alignment),
        (LayoutObjectState::Supplementary { offsets, .. }, "absoluteOffset") => {
            DispatchValue::Point(CGPoint::new(offsets.0, offsets.1))
        }
        (LayoutObjectState::Anchor { edges, .. }, "edges") => dv_int(*edges as i64),
        (LayoutObjectState::Anchor { offset, .. }, "offset") => {
            DispatchValue::Point(CGPoint::new(offset.0, offset.1))
        }
        (LayoutObjectState::Spacing { kind, value }, "fixedSpacing") => {
            DispatchValue::Double(if *kind == 0 { *value as f64 } else { 0.0 })
        }
        (LayoutObjectState::Spacing { kind, value }, "flexibleSpacing") => {
            DispatchValue::Double(if *kind == 1 { *value as f64 } else { 0.0 })
        }
        (LayoutObjectState::EdgeSpacing { leading, .. }, "leading") => DispatchValue::Object(*leading),
        (LayoutObjectState::EdgeSpacing { top, .. }, "top") => DispatchValue::Object(*top),
        (LayoutObjectState::EdgeSpacing { trailing, .. }, "trailing") => DispatchValue::Object(*trailing),
        (LayoutObjectState::EdgeSpacing { bottom, .. }, "bottom") => DispatchValue::Object(*bottom),
        _ => match selector {
            "setContentInsets:" => {
                let insets = match args.first() {
                    Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                    _ => (0.0, 0.0, 0.0, 0.0),
                };
                match rt.wave2.layout_objects.get_mut(&handle) {
                    Some(LayoutObjectState::Item { insets: slot, .. }) => *slot = insets,
                    Some(LayoutObjectState::Group { insets: slot, .. }) => *slot = insets,
                    Some(LayoutObjectState::Section { insets: slot, .. }) => *slot = insets,
                    _ => {}
                }
                DispatchValue::Void
            }
            "setSupplementaryItems:" => {
                if let Some(LayoutObjectState::Item { supplementary, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *supplementary = objects_arg(args, 0);
                }
                DispatchValue::Void
            }
            "setInterItemSpacing:" => {
                if let Some(LayoutObjectState::Group { spacing, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *spacing = object_arg(args, 0);
                }
                DispatchValue::Void
            }
            "setInterGroupSpacing:" => {
                if let Some(LayoutObjectState::Section { spacing, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *spacing = float_arg(args, 0) as f32;
                }
                DispatchValue::Void
            }
            "setOrthogonalScrollingBehavior:" => {
                if let Some(LayoutObjectState::Section { orthogonal, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *orthogonal = int_arg(args, 0);
                }
                DispatchValue::Void
            }
            "setBoundarySupplementaryItems:" => {
                if let Some(LayoutObjectState::Section { supplementary, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *supplementary = objects_arg(args, 0);
                }
                DispatchValue::Void
            }
            "setDecorationItems:" => {
                if let Some(LayoutObjectState::Section { decoration, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *decoration = objects_arg(args, 0);
                }
                DispatchValue::Void
            }
            "setAbsoluteOffset:" => {
                let point = point_arg(args, 0);
                if let Some(LayoutObjectState::Supplementary { offsets, .. }) =
                    rt.wave2.layout_objects.get_mut(&handle)
                {
                    *offsets = (point.x, point.y);
                }
                DispatchValue::Void
            }
            "setEdgeSpacing:" | "setVisibleItemsInvalidationHandler:" | "setPinToVisibleBounds:"
            | "setZIndex:" => DispatchValue::Void,
            "edgeSpacing" => DispatchValue::Object(0),
            "pinToVisibleBounds" => dv_int(0),
            "zIndex" => dv_int(0),
            "visibleItemsInvalidationHandler" => DispatchValue::Object(0),
            _ => return None,
        },
    };
    Some(Ok(result))
}

fn make_dimension(rt: &mut UIKitRuntime, kind: i64, value: f64) -> u64 {
    let handle = rt.alloc_aux("NSCollectionLayoutDimension");
    rt.wave2.layout_objects.insert(
        handle,
        LayoutObjectState::Dimension {
            kind,
            value: value as f32,
        },
    );
    handle
}

fn make_size(rt: &mut UIKitRuntime, width: u64, height: u64) -> u64 {
    let handle = rt.alloc_aux("NSCollectionLayoutSize");
    rt.wave2
        .layout_objects
        .insert(handle, LayoutObjectState::Size { width, height });
    handle
}

// ---------------------------------------------------------------
// Animations
// ---------------------------------------------------------------

fn queue_animation(rt: &mut UIKitRuntime, block: u64, completion: u64, duration: f64) {
    if block == 0 && completion == 0 {
        return;
    }
    rt.wave2.pending_events.push(Wave2Event::Animate {
        block,
        completion,
        duration,
    });
}

fn view_class_dispatch(rt: &mut UIKitRuntime, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "animateWithDuration:animations:" => {
            queue_animation(rt, object_arg(args, 1), 0, float_arg(args, 0));
            DispatchValue::Void
        }
        "animateWithDuration:animations:completion:" => {
            queue_animation(rt, object_arg(args, 1), object_arg(args, 2), float_arg(args, 0));
            DispatchValue::Void
        }
        "animateWithDuration:delay:options:animations:completion:" => {
            queue_animation(rt, object_arg(args, 3), object_arg(args, 4), float_arg(args, 0));
            DispatchValue::Void
        }
        "animateWithDuration:delay:usingSpringWithDamping:initialSpringVelocity:options:animations:completion:" => {
            queue_animation(rt, object_arg(args, 5), object_arg(args, 6), float_arg(args, 0));
            DispatchValue::Void
        }
        "animateWithSpringDuration:bounce:initialSpringVelocity:delay:options:animations:completion:"
        | "animateSpringDuration:bounce:initialSpringVelocity:delay:options:animations:completion:" => {
            queue_animation(rt, object_arg(args, 5), object_arg(args, 6), float_arg(args, 0));
            DispatchValue::Void
        }
        "animateKeyframesWithDuration:delay:options:animations:completion:" => {
            queue_animation(rt, object_arg(args, 3), object_arg(args, 4), float_arg(args, 0));
            DispatchValue::Void
        }
        "addKeyframeWithRelativeStartTime:relativeDuration:animations:" => {
            queue_animation(rt, object_arg(args, 2), 0, 0.0);
            DispatchValue::Void
        }
        "transitionWithView:duration:options:animations:completion:" => {
            queue_animation(rt, object_arg(args, 3), object_arg(args, 4), float_arg(args, 1));
            DispatchValue::Void
        }
        "transitionFromView:toView:duration:options:completion:" => {
            let from = object_arg(args, 0);
            let to = object_arg(args, 1);
            let completion = object_arg(args, 4);
            if from != 0 && rt.views.contains_key(&ViewId(from as u32)) {
                let superview = rt
                    .views
                    .get(&ViewId(from as u32))
                    .and_then(|v| v.superview);
                if to != 0 && rt.views.contains_key(&ViewId(to as u32)) {
                    if let Some(superview) = superview {
                        let frame = rt
                            .views
                            .get(&ViewId(from as u32))
                            .map(|v| v.frame)
                            .unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
                        let _ = rt.remove_view_from_superview(ViewId(from as u32));
                        let _ = rt.insert_subview(superview, ViewId(to as u32), i64::MAX);
                        if let Some(v) = rt.views.get_mut(&ViewId(to as u32)) {
                            v.set_frame(frame);
                        }
                    }
                }
            }
            queue_animation(rt, 0, completion, float_arg(args, 2));
            DispatchValue::Void
        }
        "beginAnimations:context:" => {
            rt.wave2.animation_contexts.push(AnimationContext {
                identifier: text_arg(args, 0),
                duration: 0.2,
                ..Default::default()
            });
            DispatchValue::Void
        }
        "commitAnimations" => {
            if let Some(context) = rt.wave2.animation_contexts.pop() {
                if context.delegate.id != 0 && !context.did_stop.is_empty() {
                    rt.wave2.pending_events.push(Wave2Event::Action {
                        sender: ViewId(0),
                        target: context.delegate.id,
                        action: context.did_stop.clone(),
                    });
                }
            }
            DispatchValue::Void
        }
        "setAnimationDuration:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.duration = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationDelay:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.delay = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationCurve:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.curve = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationRepeatCount:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.repeat_count = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "setAnimationRepeatAutoreverses:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.autoreverses = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationBeginsFromCurrentState:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.begins_from_current = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationDelegate:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationWillStartSelector:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.will_start = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationDidStopSelector:" => {
            if let Some(context) = rt.wave2.animation_contexts.last_mut() {
                context.did_stop = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setAnimationsEnabled:" => {
            rt.wave2.app.animations_enabled = bool_arg(args, 0);
            DispatchValue::Void
        }
        "areAnimationsEnabled" => dv_int(i64::from(rt.wave2.app.animations_enabled)),
        "performWithoutAnimation:" => {
            queue_animation(rt, object_arg(args, 0), 0, 0.0);
            DispatchValue::Void
        }
        "appearance" => {
            let handle = rt.alloc_aux("UIAppearance");
            rt.wave2.appearance_proxies.insert(
                handle,
                AppearanceProxy {
                    class_name: "UIView".to_string(),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        "appearanceWhenContainedInInstancesOfClasses:" => {
            let handle = rt.alloc_aux("UIAppearance");
            rt.wave2.appearance_proxies.insert(
                handle,
                AppearanceProxy {
                    class_name: "UIView".to_string(),
                    containment: objects_arg(args, 0)
                        .iter()
                        .map(|o| {
                            rt.objc
                                .class(ClassId(*o as u32))
                                .map(|c| c.name.clone())
                                .unwrap_or_default()
                        })
                        .collect(),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        "appearanceForTraitCollection:" => {
            let handle = rt.alloc_aux("UIAppearance");
            rt.wave2.appearance_proxies.insert(
                handle,
                AppearanceProxy {
                    class_name: "UIView".to_string(),
                    trait_collection: object_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        "appearanceForTraitCollection:whenContainedInInstancesOfClasses:" => {
            let handle = rt.alloc_aux("UIAppearance");
            rt.wave2.appearance_proxies.insert(
                handle,
                AppearanceProxy {
                    class_name: "UIView".to_string(),
                    trait_collection: object_arg(args, 0),
                    containment: objects_arg(args, 1)
                        .iter()
                        .map(|o| {
                            rt.objc
                                .class(ClassId(*o as u32))
                                .map(|c| c.name.clone())
                                .unwrap_or_default()
                        })
                        .collect(),
                },
            );
            DispatchValue::Object(handle)
        }
        "layerClass" => DispatchValue::Object(
            rt.objc
                .class_id("CALayer")
                .map(|id| id.0 as u64)
                .unwrap_or(0),
        ),
        _ => return None,
    };
    Some(Ok(result))
}

fn animator_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithDuration:curve:animations:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.duration = float_arg(args, 0);
                animator.curve = int_arg(args, 1);
                let block = object_arg(args, 2);
                if block != 0 {
                    animator.animations.push(block);
                }
            }
            DispatchValue::Object(handle)
        }
        "initWithDuration:controlPoint1:controlPoint2:animations:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.duration = float_arg(args, 0);
                let block = object_arg(args, 3);
                if block != 0 {
                    animator.animations.push(block);
                }
            }
            DispatchValue::Object(handle)
        }
        "initWithDuration:dampingRatio:animations:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.duration = float_arg(args, 0);
                animator.damping = float_arg(args, 1);
                let block = object_arg(args, 2);
                if block != 0 {
                    animator.animations.push(block);
                }
            }
            DispatchValue::Object(handle)
        }
        "addAnimations:" => {
            let block = object_arg(args, 0);
            if block != 0 {
                if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                    animator.animations.push(block);
                }
            }
            DispatchValue::Void
        }
        "addAnimations:delayFactor:" => {
            let block = object_arg(args, 0);
            if block != 0 {
                if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                    animator.animations.push(block);
                }
            }
            DispatchValue::Void
        }
        "addCompletion:" => {
            let block = object_arg(args, 0);
            if block != 0 {
                if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                    animator.completions.push(block);
                }
            }
            DispatchValue::Void
        }
        "startAnimation" => {
            let (animations, completions, duration) = rt
                .wave2
                .animators
                .get(&handle)
                .map(|a| (a.animations.clone(), a.completions.clone(), a.duration))
                .unwrap_or_default();
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.state = 1;
                animator.running = true;
                animator.fraction = 1.0;
            }
            for block in animations {
                queue_animation(rt, block, 0, duration);
            }
            for completion in completions {
                queue_animation(rt, 0, completion, duration);
            }
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.state = 2;
                animator.running = false;
            }
            DispatchValue::Void
        }
        "startAnimationAfterDelay:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.delay = float_arg(args, 0);
            }
            let _ = animator_dispatch(rt, handle, "startAnimation", &[]);
            DispatchValue::Void
        }
        "pauseAnimation" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.state = 0;
                animator.running = false;
            }
            DispatchValue::Void
        }
        "stopAnimation:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.state = 2;
                animator.running = false;
            }
            DispatchValue::Void
        }
        "finishAnimationAtPosition:" => {
            let completions = rt
                .wave2
                .animators
                .get(&handle)
                .map(|a| a.completions.clone())
                .unwrap_or_default();
            for completion in completions {
                queue_animation(rt, 0, completion, 0.0);
            }
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.state = 2;
                animator.running = false;
            }
            DispatchValue::Void
        }
        "continueAnimationWithTimingParameters:durationFactor:" => {
            let _ = animator_dispatch(rt, handle, "startAnimation", &[]);
            DispatchValue::Void
        }
        "duration" => DispatchValue::Double(
            rt.wave2.animators.get(&handle).map(|a| a.duration).unwrap_or(0.0),
        ),
        "delay" => DispatchValue::Double(
            rt.wave2.animators.get(&handle).map(|a| a.delay).unwrap_or(0.0),
        ),
        "setDelay:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.delay = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "state" => dv_int(rt.wave2.animators.get(&handle).map(|a| a.state).unwrap_or(0)),
        "isRunning" => dv_int(i64::from(
            rt.wave2.animators.get(&handle).map(|a| a.running).unwrap_or(false),
        )),
        "fractionComplete" => DispatchValue::Double(
            rt.wave2.animators.get(&handle).map(|a| a.fraction).unwrap_or(0.0),
        ),
        "setFractionComplete:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.fraction = float_arg(args, 0).clamp(0.0, 1.0);
            }
            DispatchValue::Void
        }
        "isReversed" => dv_int(i64::from(
            rt.wave2.animators.get(&handle).map(|a| a.reversed).unwrap_or(false),
        )),
        "setReversed:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.reversed = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "scrubsLinearly" => dv_int(i64::from(
            rt.wave2.animators.get(&handle).map(|a| a.scrubs_linearly).unwrap_or(false),
        )),
        "setScrubsLinearly:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.scrubs_linearly = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isUserInteractionEnabled" => dv_int(i64::from(
            rt.wave2.animators.get(&handle).map(|a| a.user_interaction).unwrap_or(true),
        )),
        "setUserInteractionEnabled:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.user_interaction = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "pausesOnCompletion" => dv_int(i64::from(
            rt.wave2.animators.get(&handle).map(|a| a.pauses_on_completion).unwrap_or(false),
        )),
        "setPausesOnCompletion:" => {
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.pauses_on_completion = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Graphics contexts and bezier paths
// ---------------------------------------------------------------

/// Begin an image graphics context (UIGraphicsBeginImageContext).
pub fn graphics_begin_image(rt: &mut UIKitRuntime, size: CGSize, opaque: bool, scale: f32) {
    let scale = if scale == 0.0 { 3.0 } else { scale };
    let width = (size.width * scale).max(1.0) as usize;
    let height = (size.height * scale).max(1.0) as usize;
    let Ok(mut context) = CGContext::new(width, height) else {
        return;
    };
    if opaque {
        context.set_fill_color(CGColor::black());
        context.fill_rect(CGRect::new(0.0, 0.0, width as f32, height as f32));
    }
    context.scale_ctm(scale, scale);
    rt.wave2.graphics_stack.push(context);
}

/// End the top image context, returning the image handle.
pub fn graphics_end_image(rt: &mut UIKitRuntime) -> u64 {
    let Some(context) = rt.wave2.graphics_stack.pop() else {
        return 0;
    };
    let image = CGImage::from_context(&context);
    rt.register_image(ImageState {
        image,
        scale: 3.0,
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

/// The current graphics context, if any.
/// Snapshot the current graphics context as an image
/// without popping it (UIGraphicsGetImageFromCurrentImageContext).
pub fn graphics_snapshot_image(rt: &mut UIKitRuntime) -> u64 {
    let Some(context) = rt.wave2.graphics_stack.last() else {
        return 0;
    };
    let image = CGImage::from_context(context);
    rt.register_image(ImageState {
        image,
        scale: 3.0,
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

/// Begin a PDF graphics context (UIGraphicsBeginPDFContextToData
/// and friends).
pub fn graphics_begin_pdf(rt: &mut UIKitRuntime, to_file: String, data_target: u64, size: (f32, f32)) {
    let size = if size.0 > 0.0 { size } else { (612.0, 792.0) };
    rt.wave2.pdf_stack.push(PdfState {
        pages: Vec::new(),
        current: None,
        page_size: size,
        to_file,
        data_target,
        destinations: Vec::new(),
    });
    pdf_begin_page(rt, size);
}

/// Begin the next PDF page.
pub fn graphics_begin_pdf_page(rt: &mut UIKitRuntime, size: (f32, f32)) {
    let size = if size.0 > 0.0 {
        size
    } else {
        rt.wave2
            .pdf_stack
            .last()
            .map(|pdf| pdf.page_size)
            .unwrap_or((612.0, 792.0))
    };
    pdf_begin_page(rt, size);
}

/// The current PDF page bounds.
pub fn graphics_pdf_bounds(rt: &UIKitRuntime) -> CGRect {
    let size = rt
        .wave2
        .pdf_stack
        .last()
        .map(|pdf| pdf.page_size)
        .unwrap_or((612.0, 792.0));
    CGRect::new(0.0, 0.0, size.0, size.1)
}

/// A fresh path object for CGPath token use.
pub fn path_new(rt: &mut UIKitRuntime) -> u64 {
    let handle = rt.alloc_aux("UIBezierPath");
    rt.wave2.paths.entry(handle).or_default();
    handle
}

pub fn graphics_current(rt: &mut UIKitRuntime) -> Option<&mut CGContext> {
    rt.wave2.graphics_stack.last_mut()
}

fn bezier_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithRect:" => {
            let rect = rect_arg(args, 0);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = rect_path(rect);
            }
            DispatchValue::Object(handle)
        }
        "initWithOvalInRect:" => {
            let rect = rect_arg(args, 0);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                let mut path = coregraphics::path::CGPath::new();
                path.add_ellipse_in_rect(rect);
                state.path = path;
            }
            DispatchValue::Object(handle)
        }
        "initWithRoundedRect:cornerRadius:" => {
            let rect = rect_arg(args, 0);
            let radius = float_arg(args, 1) as f32;
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = rounded_rect_path(rect, radius);
            }
            DispatchValue::Object(handle)
        }
        "initWithRoundedRect:byRoundingCorners:cornerRadii:" => {
            let rect = rect_arg(args, 0);
            let radii = match args.get(2) {
                Some(DispatchArg::Size(s)) => s.width,
                _ => 0.0,
            };
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = rounded_rect_path(rect, radii);
            }
            DispatchValue::Object(handle)
        }
        "initWithArcCenter:radius:startAngle:endAngle:clockwise:" => {
            let center = point_arg(args, 0);
            let radius = float_arg(args, 1) as f32;
            let start = float_arg(args, 2) as f32;
            let end = float_arg(args, 3) as f32;
            let clockwise = bool_arg(args, 4);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = arc_path(center, radius, start, end, clockwise);
            }
            DispatchValue::Object(handle)
        }
        "initWithCGPath:" => DispatchValue::Object(handle),
        "moveToPoint:" => {
            let point = point_arg(args, 0);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path.move_to(point);
            }
            DispatchValue::Void
        }
        "addLineToPoint:" => {
            let point = point_arg(args, 0);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path.add_line_to(point);
            }
            DispatchValue::Void
        }
        "addCurveToPoint:controlPoint1:controlPoint2:" => {
            let end = point_arg(args, 0);
            let c1 = point_arg(args, 1);
            let c2 = point_arg(args, 2);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path.add_curve_to(c1, c2, end);
            }
            DispatchValue::Void
        }
        "addQuadCurveToPoint:controlPoint:" => {
            let end = point_arg(args, 0);
            let control = point_arg(args, 1);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path.add_curve_to(control, control, end);
            }
            DispatchValue::Void
        }
        "addArcWithCenter:radius:startAngle:endAngle:clockwise:" => {
            let center = point_arg(args, 0);
            let radius = float_arg(args, 1) as f32;
            let start = float_arg(args, 2) as f32;
            let end = float_arg(args, 3) as f32;
            let clockwise = bool_arg(args, 4);
            let arc = arc_path(center, radius, start, end, clockwise);
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                append_path(&mut state.path, &arc);
            }
            DispatchValue::Void
        }
        "closePath" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path.close();
            }
            DispatchValue::Void
        }
        "removeAllPoints" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = coregraphics::path::CGPath::new();
            }
            DispatchValue::Void
        }
        "appendPath:" => {
            let other = object_arg(args, 0);
            let other_path = rt.wave2.paths.get(&other).map(|p| p.path.clone());
            if let Some(other_path) = other_path {
                if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                    append_path(&mut state.path, &other_path);
                }
            }
            DispatchValue::Void
        }
        "applyTransform:" => {
            let transform = match args.first() {
                Some(DispatchArg::Transform(t)) => *t,
                _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            };
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.path = transform_path(&state.path, transform);
            }
            DispatchValue::Void
        }
        "isEmpty" => dv_int(i64::from(
            rt.wave2
                .paths
                .get(&handle)
                .map(|p| p.path.flattened_subpaths().is_empty())
                .unwrap_or(true),
        )),
        "bounds" => DispatchValue::Rect(
            rt.wave2
                .paths
                .get(&handle)
                .map(|p| path_bounds(&p.path))
                .unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)),
        ),
        "currentPoint" => DispatchValue::Point(
            rt.wave2
                .paths
                .get(&handle)
                .and_then(|p| p.path.flattened_subpaths().last().and_then(|s| s.last().copied()))
                .unwrap_or(CGPoint::new(0.0, 0.0)),
        ),
        "containsPoint:" => {
            let point = point_arg(args, 0);
            let contains = rt
                .wave2
                .paths
                .get(&handle)
                .map(|p| point_in_path(&p.path, point, p.even_odd))
                .unwrap_or(false);
            dv_int(i64::from(contains))
        }
        "lineWidth" => DispatchValue::Double(
            rt.wave2.paths.get(&handle).map(|p| p.line_width).unwrap_or(1.0) as f64,
        ),
        "setLineWidth:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.line_width = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "lineCapStyle" => dv_int(rt.wave2.paths.get(&handle).map(|p| p.line_cap).unwrap_or(0)),
        "setLineCapStyle:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.line_cap = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "lineJoinStyle" => dv_int(rt.wave2.paths.get(&handle).map(|p| p.line_join).unwrap_or(0)),
        "setLineJoinStyle:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.line_join = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "miterLimit" => DispatchValue::Double(
            rt.wave2.paths.get(&handle).map(|p| p.miter_limit).unwrap_or(10.0) as f64,
        ),
        "setMiterLimit:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.miter_limit = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "flatness" => DispatchValue::Double(
            rt.wave2.paths.get(&handle).map(|p| p.flatness).unwrap_or(0.6) as f64,
        ),
        "setFlatness:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.flatness = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "usesEvenOddFillRule" => dv_int(i64::from(
            rt.wave2.paths.get(&handle).map(|p| p.even_odd).unwrap_or(false),
        )),
        "setUsesEvenOddFillRule:" => {
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.even_odd = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setLineDash:count:phase:" => {
            let dash = match args.first() {
                Some(DispatchArg::Data(d)) => d
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(state) = rt.wave2.paths.get_mut(&handle) {
                state.dash = dash;
                state.dash_phase = float_arg(args, 2) as f32;
            }
            DispatchValue::Void
        }
        "fill" => {
            if let Some(context) = rt.wave2.graphics_stack.last_mut() {
                if let Some(state) = rt.wave2.paths.get(&handle) {
                    let path = state.path.clone();
                    let _ = coregraphics::fill_path(context, &path);
                }
            }
            DispatchValue::Void
        }
        "fillWithBlendMode:alpha:" => {
            if let Some(context) = rt.wave2.graphics_stack.last_mut() {
                if let Some(state) = rt.wave2.paths.get(&handle) {
                    let path = state.path.clone();
                    let _ = coregraphics::fill_path(context, &path);
                }
            }
            DispatchValue::Void
        }
        "stroke" => {
            if let Some(context) = rt.wave2.graphics_stack.last_mut() {
                if let Some(state) = rt.wave2.paths.get(&handle) {
                    let path = state.path.clone();
                    let width = state.line_width;
                    stroke_path(context, &path, width);
                }
            }
            DispatchValue::Void
        }
        "strokeWithBlendMode:alpha:" => {
            if let Some(context) = rt.wave2.graphics_stack.last_mut() {
                if let Some(state) = rt.wave2.paths.get(&handle) {
                    let path = state.path.clone();
                    let width = state.line_width;
                    stroke_path(context, &path, width);
                }
            }
            DispatchValue::Void
        }
        "addClip" => {
            if let Some(context) = rt.wave2.graphics_stack.last_mut() {
                if let Some(state) = rt.wave2.paths.get(&handle) {
                    let bounds = path_bounds(&state.path);
                    context.clip_to_user_rect(bounds);
                }
            }
            DispatchValue::Void
        }
        "CGPath" => DispatchValue::Object(handle),
        "bezierPathByReversingPath" => {
            let copy = rt.alloc_aux("UIBezierPath");
            let mut state = rt.wave2.paths.get(&handle).cloned().unwrap_or_default();
            state.path = reverse_path(&state.path);
            rt.wave2.paths.insert(copy, state);
            DispatchValue::Object(copy)
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn rect_path(rect: CGRect) -> coregraphics::path::CGPath {
    let mut path = coregraphics::path::CGPath::new();
    path.move_to(CGPoint::new(rect.origin.x, rect.origin.y));
    path.add_line_to(CGPoint::new(rect.origin.x + rect.size.width, rect.origin.y));
    path.add_line_to(CGPoint::new(
        rect.origin.x + rect.size.width,
        rect.origin.y + rect.size.height,
    ));
    path.add_line_to(CGPoint::new(rect.origin.x, rect.origin.y + rect.size.height));
    path.close();
    path
}

fn rounded_rect_path(rect: CGRect, radius: f32) -> coregraphics::path::CGPath {
    let r = radius.min(rect.size.width / 2.0).min(rect.size.height / 2.0).max(0.0);
    let (x, y, w, h) = (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height);
    let k = r * 0.5523;
    let mut path = coregraphics::path::CGPath::new();
    path.move_to(CGPoint::new(x + r, y));
    path.add_line_to(CGPoint::new(x + w - r, y));
    path.add_curve_to(
        CGPoint::new(x + w - r + k, y),
        CGPoint::new(x + w, y + r - k),
        CGPoint::new(x + w, y + r),
    );
    path.add_line_to(CGPoint::new(x + w, y + h - r));
    path.add_curve_to(
        CGPoint::new(x + w, y + h - r + k),
        CGPoint::new(x + w - r + k, y + h),
        CGPoint::new(x + w - r, y + h),
    );
    path.add_line_to(CGPoint::new(x + r, y + h));
    path.add_curve_to(
        CGPoint::new(x + r - k, y + h),
        CGPoint::new(x, y + h - r + k),
        CGPoint::new(x, y + h - r),
    );
    path.add_line_to(CGPoint::new(x, y + r));
    path.add_curve_to(
        CGPoint::new(x, y + r - k),
        CGPoint::new(x + r - k, y),
        CGPoint::new(x + r, y),
    );
    path.close();
    path
}

fn arc_path(center: CGPoint, radius: f32, start: f32, end: f32, clockwise: bool) -> coregraphics::path::CGPath {
    let mut path = coregraphics::path::CGPath::new();
    let sweep = if clockwise {
        let mut s = end - start;
        while s > 0.0 {
            s -= std::f32::consts::TAU;
        }
        if s == 0.0 {
            s = -std::f32::consts::TAU;
        }
        s
    } else {
        let mut s = end - start;
        while s < 0.0 {
            s += std::f32::consts::TAU;
        }
        if s == 0.0 {
            s = std::f32::consts::TAU;
        }
        s
    };
    let steps = ((sweep.abs() / (std::f32::consts::PI / 16.0)).ceil() as usize).max(1);
    for i in 0..=steps {
        let angle = start + sweep * (i as f32 / steps as f32);
        let point = CGPoint::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        );
        if i == 0 {
            path.move_to(point);
        } else {
            path.add_line_to(point);
        }
    }
    path
}

fn append_path(target: &mut coregraphics::path::CGPath, other: &coregraphics::path::CGPath) {
    for subpath in other.flattened_subpaths() {
        for (index, point) in subpath.iter().enumerate() {
            if index == 0 {
                target.move_to(*point);
            } else {
                target.add_line_to(*point);
            }
        }
        target.close();
    }
}

fn transform_path(path: &coregraphics::path::CGPath, t: [f64; 6]) -> coregraphics::path::CGPath {
    let mut out = coregraphics::path::CGPath::new();
    for subpath in path.flattened_subpaths() {
        for (index, point) in subpath.iter().enumerate() {
            let x = (t[0] * point.x as f64 + t[2] * point.y as f64 + t[4]) as f32;
            let y = (t[1] * point.x as f64 + t[3] * point.y as f64 + t[5]) as f32;
            if index == 0 {
                out.move_to(CGPoint::new(x, y));
            } else {
                out.add_line_to(CGPoint::new(x, y));
            }
        }
        out.close();
    }
    out
}

fn reverse_path(path: &coregraphics::path::CGPath) -> coregraphics::path::CGPath {
    let mut out = coregraphics::path::CGPath::new();
    for subpath in path.flattened_subpaths() {
        for (index, point) in subpath.iter().rev().enumerate() {
            if index == 0 {
                out.move_to(*point);
            } else {
                out.add_line_to(*point);
            }
        }
        out.close();
    }
    out
}

fn path_bounds(path: &coregraphics::path::CGPath) -> CGRect {
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    for subpath in path.flattened_subpaths() {
        for point in subpath {
            min_x = min_x.min(point.x);
            min_y = min_y.min(point.y);
            max_x = max_x.max(point.x);
            max_y = max_y.max(point.y);
        }
    }
    if min_x == f32::MAX {
        return CGRect::new(0.0, 0.0, 0.0, 0.0);
    }
    CGRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

fn point_in_path(path: &coregraphics::path::CGPath, point: CGPoint, even_odd: bool) -> bool {
    let mut crossings = 0i32;
    for subpath in path.flattened_subpaths() {
        if subpath.len() < 2 {
            continue;
        }
        for i in 0..subpath.len() {
            let a = subpath[i];
            let b = subpath[(i + 1) % subpath.len()];
            if (a.y > point.y) != (b.y > point.y) {
                let x = a.x + (point.y - a.y) / (b.y - a.y) * (b.x - a.x);
                if point.x < x {
                    crossings += 1;
                }
            }
        }
    }
    if even_odd {
        crossings % 2 != 0
    } else {
        crossings != 0
    }
}

fn stroke_path(context: &mut CGContext, path: &coregraphics::path::CGPath, width: f32) {
    context.set_line_width(width);
    for subpath in path.flattened_subpaths() {
        for pair in subpath.windows(2) {
            context.stroke_line(pair[0], pair[1]);
        }
    }
}


// ---------------------------------------------------------------
// Feedback, effects, motion, appearance proxies
// ---------------------------------------------------------------

fn feedback_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    use crate::haptics::{enqueue, HapticIntent, ImpactStyle, NotificationKind};
    let result = match selector {
        "initWithStyle:" => {
            rt.wave2.feedback.insert(handle, int_arg(args, 0));
            DispatchValue::Object(handle)
        }
        // Android's Vibrator has no warm-up state to prime, so
        // prepare records readiness only; the first real
        // intent plays at full strength either way.
        "prepare" => {
            rt.wave2.haptic_prepared.insert(handle);
            DispatchValue::Void
        }
        "impactOccurred" => {
            let style = ImpactStyle::from_raw(rt.wave2.feedback.get(&handle).copied().unwrap_or(1));
            enqueue(&mut rt.wave2.haptic_queue, HapticIntent::Impact { style, intensity: 1.0 });
            DispatchValue::Void
        }
        "impactOccurredWithIntensity:" | "impactOccurredIntensity:" => {
            let style = ImpactStyle::from_raw(rt.wave2.feedback.get(&handle).copied().unwrap_or(1));
            let intensity = float_arg(args, 0).clamp(0.0, 1.0) as f32;
            enqueue(&mut rt.wave2.haptic_queue, HapticIntent::Impact { style, intensity });
            DispatchValue::Void
        }
        "selectionChanged" => {
            enqueue(&mut rt.wave2.haptic_queue, HapticIntent::Selection);
            DispatchValue::Void
        }
        "notificationOccurred:" => {
            let kind = NotificationKind::from_raw(int_arg(args, 0));
            enqueue(&mut rt.wave2.haptic_queue, HapticIntent::Notification { kind });
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn effect_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithBlurEffect:" => {
            let blur = object_arg(args, 0);
            let style = rt.wave2.effects.get(&blur).map(|e| e.style).unwrap_or(0);
            if let Some(effect) = rt.wave2.effects.get_mut(&handle) {
                effect.kind = 1;
                effect.style = style;
            }
            DispatchValue::Object(handle)
        }
        "style" => dv_int(rt.wave2.effects.get(&handle).map(|e| e.style).unwrap_or(0)),
        "blurEffect" => {
            let style = rt.wave2.effects.get(&handle).map(|e| e.style).unwrap_or(0);
            let blur = rt.alloc_aux("UIBlurEffect");
            rt.wave2.effects.insert(
                blur,
                EffectState {
                    kind: 0,
                    style,
                    ..Default::default()
                },
            );
            DispatchValue::Object(blur)
        }
        "tintColor" => {
            let color = rt.wave2.effects.get(&handle).and_then(|e| e.tint);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(effect) = rt.wave2.effects.get_mut(&handle) {
                effect.tint = color;
            }
            DispatchValue::Void
        }
        "isInteractive" => dv_int(0),
        "setInteractive:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn visual_effect_view_dispatch(rt: &mut UIKitRuntime, view: ViewId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithEffect:" => {
            let effect = object_arg(args, 0);
            let state = rt.wave2.effects.get(&effect).cloned().unwrap_or_default();
            let content = rt
                .visual_effect_views
                .get(&view)
                .map(|v| v.content_view)
                .unwrap_or(ViewId(0));
            rt.visual_effect_views.insert(
                view,
                UIVisualEffectView::new(view, Some(blur_effect(state.style)), content),
            );
            DispatchValue::Object(view.0 as u64)
        }
        "effect" => {
            let effect = rt
                .visual_effect_views
                .get(&view)
                .and_then(|v| v.effect.clone());
            match effect {
                Some(effect) => {
                    let style = effect.blur_style().map(blur_style_value).unwrap_or(0);
                    let handle = rt.alloc_aux("UIBlurEffect");
                    rt.wave2.effects.insert(
                        handle,
                        EffectState {
                            kind: 0,
                            style,
                            ..Default::default()
                        },
                    );
                    DispatchValue::Object(handle)
                }
                None => DispatchValue::Object(0),
            }
        }
        "setEffect:" => {
            let effect = object_arg(args, 0);
            let state = rt.wave2.effects.get(&effect).cloned().unwrap_or_default();
            if let Some(v) = rt.visual_effect_views.get_mut(&view) {
                v.effect = if effect != 0 {
                    Some(blur_effect(state.style))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        "contentView" => DispatchValue::Object(
            rt.visual_effect_views
                .get(&view)
                .map(|v| v.content_view.0 as u64)
                .unwrap_or(0),
        ),
        _ => return None,
    };
    Some(Ok(result))
}

fn blur_style_value(style: UIBlurEffectStyle) -> i64 {
    match style {
        UIBlurEffectStyle::ExtraLight => 0,
        UIBlurEffectStyle::Light => 1,
        UIBlurEffectStyle::Dark => 2,
        UIBlurEffectStyle::Regular => 3,
        UIBlurEffectStyle::Prominent => 4,
        UIBlurEffectStyle::SystemUltraThinMaterial => 5,
        UIBlurEffectStyle::SystemThinMaterial => 6,
        UIBlurEffectStyle::SystemMaterial => 7,
        UIBlurEffectStyle::SystemThickMaterial => 8,
        UIBlurEffectStyle::SystemChromeMaterial => 9,
    }
}

fn blur_effect(style: i64) -> UIVisualEffect {
    let style = match style {
        0 => UIBlurEffectStyle::ExtraLight,
        1 => UIBlurEffectStyle::Light,
        2 => UIBlurEffectStyle::Dark,
        4 => UIBlurEffectStyle::Prominent,
        5 => UIBlurEffectStyle::SystemUltraThinMaterial,
        6 => UIBlurEffectStyle::SystemThinMaterial,
        7 => UIBlurEffectStyle::SystemMaterial,
        8 => UIBlurEffectStyle::SystemThickMaterial,
        9 => UIBlurEffectStyle::SystemChromeMaterial,
        _ => UIBlurEffectStyle::Regular,
    };
    UIVisualEffect::Blur(UIBlurEffect::new(style))
}

fn motion_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithKeyPath:type:minimumRelativeValue:maximumRelativeValue:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.key_path = text_arg(args, 0);
                effect.effect_type = int_arg(args, 1);
                effect.minimum = float_arg(args, 2);
                effect.maximum = float_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "initWithMotionEffects:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.group_effects = objects_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "setKeyPath:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.key_path = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setType:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.effect_type = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setMotionEffects:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.group_effects = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "keyPath" => DispatchValue::Text(
            rt.wave2.motion_effects.get(&handle).map(|e| e.key_path.clone()).unwrap_or_default(),
        ),
        "type" => dv_int(
            rt.wave2.motion_effects.get(&handle).map(|e| e.effect_type).unwrap_or(0),
        ),
        "minimumRelativeValue" => DispatchValue::Double(
            rt.wave2.motion_effects.get(&handle).map(|e| e.minimum).unwrap_or(0.0),
        ),
        "setMinimumRelativeValue:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.minimum = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "maximumRelativeValue" => DispatchValue::Double(
            rt.wave2.motion_effects.get(&handle).map(|e| e.maximum).unwrap_or(0.0),
        ),
        "setMaximumRelativeValue:" => {
            if let Some(effect) = rt.wave2.motion_effects.get_mut(&handle) {
                effect.maximum = float_arg(args, 0);
            }
            DispatchValue::Void
        }
        "motionEffects" => DispatchValue::Objects(
            rt.wave2.motion_effects.get(&handle).map(|e| e.group_effects.clone()).unwrap_or_default(),
        ),
        "keyPathsAndRelativeValuesForViewerOffset:" => DispatchValue::Object(0),
        _ => return None,
    };
    Some(Ok(result))
}

/// Appearance proxy dispatch: setters record against the
/// target class and apply to existing instances.
fn appearance_proxy_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let proxy = rt.wave2.appearance_proxies.get(&handle).cloned()?;
    if selector.starts_with("set") {
        rt.wave2
            .appearance_records
            .entry(proxy.class_name.clone())
            .or_default()
            .push((selector.to_string(), args.to_vec()));
        // Apply to existing instances of the class.
        let views: Vec<ViewId> = rt
            .views
            .iter()
            .filter(|(_, v)| rt.class_inherits(&v.class_name, &proxy.class_name))
            .map(|(id, _)| *id)
            .collect();
        for view in views {
            let class = rt.views.get(&view).map(|v| v.class_name.clone()).unwrap_or_default();
            let _ = rt.wave2_dispatch_value(&class, selector, view.0 as u64, args);
        }
        return Some(Ok(DispatchValue::Void));
    }
    None
}

// ---------------------------------------------------------------
// Activities, shortcut items, responders, events
// ---------------------------------------------------------------

fn activity_object_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "activityType" => {
            let kind = rt
                .wave2
                .activity_objects
                .get(&handle)
                .map(|a| a.activity_type.clone())
                .unwrap_or_default();
            if kind.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(kind)
            }
        }
        "activityTitle" => {
            let title = rt
                .wave2
                .activity_objects
                .get(&handle)
                .map(|a| a.title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "activityImage" => DispatchValue::Object(
            rt.wave2.activity_objects.get(&handle).map(|a| a.image).unwrap_or(0),
        ),
        "activityCategory" => dv_int(
            rt.wave2.activity_objects.get(&handle).map(|a| a.category).unwrap_or(0),
        ),
        "canPerformWithActivityItems:" => dv_int(1),
        "prepareWithActivityItems:" => {
            let items = objects_arg(args, 0);
            if let Some(activity) = rt.wave2.activity_objects.get_mut(&handle) {
                activity.items = items.iter().map(|o| ObjRef::handle(*o)).collect();
            }
            DispatchValue::Void
        }
        "performActivity" => {
            let kind = rt
                .wave2
                .activity_objects
                .get(&handle)
                .map(|a| a.activity_type.clone())
                .unwrap_or_default();
            let presented = rt
                .activities
                .iter()
                .find(|(_, a)| a.presented)
                .map(|(id, _)| ControllerId(id.0));
            if let Some(cid) = presented {
                containers::finish_activity(rt, cid, &kind);
            }
            DispatchValue::Void
        }
        "activityDidFinish:" => DispatchValue::Void,
        "activityViewController" => DispatchValue::Object(0),
        _ => return None,
    };
    Some(Ok(result))
}

fn shortcut_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithType:localizedTitle:localizedSubtitle:icon:userInfo:" => {
            if let Some(item) = rt.wave2.shortcut_items.get_mut(&handle) {
                item.item_type = text_arg(args, 0);
                item.title = text_arg(args, 1);
                item.subtitle = text_arg(args, 2);
                item.icon = object_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "type" => DispatchValue::Text(
            rt.wave2.shortcut_items.get(&handle).map(|i| i.item_type.clone()).unwrap_or_default(),
        ),
        "localizedTitle" => DispatchValue::Text(
            rt.wave2.shortcut_items.get(&handle).map(|i| i.title.clone()).unwrap_or_default(),
        ),
        "localizedSubtitle" => {
            let subtitle = rt
                .wave2
                .shortcut_items
                .get(&handle)
                .map(|i| i.subtitle.clone())
                .unwrap_or_default();
            if subtitle.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(subtitle)
            }
        }
        "icon" => DispatchValue::Object(
            rt.wave2.shortcut_items.get(&handle).map(|i| i.icon).unwrap_or(0),
        ),
        "userInfo" => DispatchValue::Object(0),
        _ => return None,
    };
    Some(Ok(result))
}

fn responder_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "nextResponder" => DispatchValue::Object(0),
        "canBecomeFirstResponder" => dv_int(0),
        "becomeFirstResponder" => dv_int(i64::from(rt.become_first_responder_object(handle))),
        "canResignFirstResponder" => dv_int(1),
        "resignFirstResponder" => dv_int(i64::from(rt.resign_first_responder_object(handle))),
        "isFirstResponder" => dv_int(i64::from(rt.is_first_responder_object(handle))),
        "inputView" => ref_value(
            rt.wave2
                .responder_objects
                .get(&handle)
                .map(|r| r.input_view)
                .unwrap_or_default(),
        ),
        "inputAccessoryView" => ref_value(
            rt.wave2
                .responder_objects
                .get(&handle)
                .map(|r| r.input_accessory_view)
                .unwrap_or_default(),
        ),
        "undoManager" => DispatchValue::Object(0),
        "textInputContextIdentifier" => DispatchValue::Object(0),
        "textInputMode" => DispatchValue::Object(0),
        "inputAssistantItem" => DispatchValue::Object(0),
        "targetForAction:withSender:" => {
            let action = text_arg(args, 0);
            DispatchValue::Object(rt.target_for_action(handle, &action))
        }
        "canPerformAction:withSender:" => {
            let action = text_arg(args, 0);
            dv_int(i64::from(rt.can_perform_action(handle, &action)))
        }
        "touchesBegan:withEvent:" | "touchesMoved:withEvent:" | "touchesEnded:withEvent:"
        | "touchesCancelled:withEvent:" | "motionBegan:withEvent:" | "motionEnded:withEvent:"
        | "motionCancelled:withEvent:" | "pressesBegan:withEvent:" | "pressesChanged:withEvent:"
        | "pressesEnded:withEvent:" | "pressesCancelled:withEvent:"
        | "remoteControlReceivedWithEvent:" | "buildMenuWithBuilder:" | "validateCommand:"
        | "reloadInputViews" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn event_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, _args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "type" => dv_int(rt.wave2.events.get(&handle).map(|e| e.event_type).unwrap_or(0)),
        "subtype" => dv_int(rt.wave2.events.get(&handle).map(|e| e.subtype).unwrap_or(0)),
        "timestamp" => DispatchValue::Double(
            rt.wave2.events.get(&handle).map(|e| e.timestamp).unwrap_or(0.0),
        ),
        "allTouches" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.touch_handles.clone()).unwrap_or_default(),
        ),
        "touchesForView:" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.touch_handles.clone()).unwrap_or_default(),
        ),
        "touchesForWindow:" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.touch_handles.clone()).unwrap_or_default(),
        ),
        "touchesForGestureRecognizer:" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.touch_handles.clone()).unwrap_or_default(),
        ),
        "allPresses" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.press_handles.clone()).unwrap_or_default(),
        ),
        "pressesForGestureRecognizer:" => DispatchValue::Objects(
            rt.wave2.events.get(&handle).map(|e| e.press_handles.clone()).unwrap_or_default(),
        ),
        "buttonMask" => dv_int(
            rt.wave2.events.get(&handle).map(|e| e.button_mask as i64).unwrap_or(0),
        ),
        "modifierFlags" => dv_int(
            rt.wave2.events.get(&handle).map(|e| e.modifier_flags as i64).unwrap_or(0),
        ),
        _ => return None,
    };
    Some(Ok(result))
}

fn touch_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let touch = rt.wave2.touches.get(&handle).cloned()?;
    let result = match selector {
        "phase" => dv_int(touch.phase),
        "tapCount" => dv_int(touch.tap_count as i64),
        "timestamp" => DispatchValue::Double(touch.timestamp),
        "view" => DispatchValue::Object(touch.view.map(|v| v.0 as u64).unwrap_or(0)),
        "window" => DispatchValue::Object(touch.window.map(|v| v.0 as u64).unwrap_or(0)),
        "gestureRecognizers" => DispatchValue::Objects(touch.gesture_handles.clone()),
        "type" => dv_int(touch.touch_type),
        "key" => DispatchValue::Object(0),
        "majorRadius" => DispatchValue::Double(touch.major_radius as f64),
        "locationInView:" => {
            let view = object_arg(args, 0);
            let point = CGPoint::new(touch.location.0, touch.location.1);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), point))
            } else {
                DispatchValue::Point(point)
            }
        }
        "previousLocationInView:" => {
            let view = object_arg(args, 0);
            let point = CGPoint::new(touch.previous_location.0, touch.previous_location.1);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), point))
            } else {
                DispatchValue::Point(point)
            }
        }
        "preciseLocationInView:" => {
            let view = object_arg(args, 0);
            let point = CGPoint::new(touch.location.0, touch.location.1);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), point))
            } else {
                DispatchValue::Point(point)
            }
        }
        "precisePreviousLocationInView:" => {
            let view = object_arg(args, 0);
            let point = CGPoint::new(touch.previous_location.0, touch.previous_location.1);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                DispatchValue::Point(rt.point_from_window(ViewId(view as u32), point))
            } else {
                DispatchValue::Point(point)
            }
        }
        "azimuthAngleInView:" => DispatchValue::Double(0.0),
        "azimuthUnitVectorInView:" => DispatchValue::Point(CGPoint::new(0.0, 0.0)),
        "altitudeAngle" => DispatchValue::Double(0.0),
        "estimatedProperties" => dv_int(0),
        "estimatedPropertiesExpectingUpdates" => dv_int(0),
        "force" => DispatchValue::Double(1.0),
        "maximumPossibleForce" => DispatchValue::Double(6.67),
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Printing and document interaction
// ---------------------------------------------------------------

fn print_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let print_id = PrintInteractionId(handle as u32);
    let result = match selector {
        "printInfo" => {
            let existing = rt
                .wave2
                .print_infos
                .iter()
                .find(|(_, info)| info.owner == handle)
                .map(|(h, _)| *h)
                .unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let info = rt.alloc_aux("UIPrintInfo");
                rt.wave2.print_infos.insert(
                    info,
                    PrintInfoState {
                        owner: handle,
                        ..Default::default()
                    },
                );
                DispatchValue::Object(info)
            }
        }
        "setPrintInfo:" => DispatchValue::Void,
        "printingItem" => DispatchValue::Object(0),
        "setPrintingItem:" => DispatchValue::Void,
        "printingItems" => DispatchValue::Objects(Vec::new()),
        "setPrintingItems:" => DispatchValue::Void,
        "printFormatter" => DispatchValue::Object(0),
        "setPrintFormatter:" => DispatchValue::Void,
        "printPageRenderer" => DispatchValue::Object(0),
        "setPrintPageRenderer:" => DispatchValue::Void,
        "showsPageRange" => dv_int(i64::from(
            rt.print_interactions.get(&print_id).map(|p| p.shows_page_range).unwrap_or(false),
        )),
        "setShowsPageRange:" => {
            if let Some(p) = rt.print_interactions.get_mut(&print_id) {
                p.shows_page_range = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "showsNumberOfCopies" => dv_int(1),
        "setShowsNumberOfCopies:" => DispatchValue::Void,
        "showsPaperSelectionForLoadedPapers" => dv_int(1),
        "setShowsPaperSelectionForLoadedPapers:" => DispatchValue::Void,
        "delegate" => DispatchValue::Object(0),
        "setDelegate:" => DispatchValue::Void,
        "presentAnimated:completionHandler:" => {
            let completion = object_arg(args, 1);
            if completion != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block: 0,
                    completion,
                    duration: 0.0,
                });
            }
            dv_int(1)
        }
        "presentFromRect:inView:animated:completionHandler:" => {
            let completion = object_arg(args, 3);
            if completion != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block: 0,
                    completion,
                    duration: 0.0,
                });
            }
            dv_int(1)
        }
        "presentFromBarButtonItem:animated:completionHandler:" => {
            let completion = object_arg(args, 2);
            if completion != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block: 0,
                    completion,
                    duration: 0.0,
                });
            }
            dv_int(1)
        }
        "dismissAnimated:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn print_info_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "printerID" => {
            let id = rt
                .wave2
                .print_infos
                .get(&handle)
                .map(|p| p.printer_id.clone())
                .unwrap_or_default();
            if id.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(id)
            }
        }
        "setPrinterID:" => {
            if let Some(info) = rt.wave2.print_infos.get_mut(&handle) {
                info.printer_id = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "jobName" => {
            let name = rt.wave2.print_infos.get(&handle).map(|i| i.job_name.clone()).unwrap_or_default();
            if name.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(name)
            }
        }
        "setJobName:" => {
            if let Some(info) = rt.wave2.print_infos.get_mut(&handle) {
                info.job_name = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "outputType" => dv_int(
            rt.wave2.print_infos.get(&handle).map(|i| i.output_type).unwrap_or(0),
        ),
        "setOutputType:" => {
            if let Some(info) = rt.wave2.print_infos.get_mut(&handle) {
                info.output_type = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "orientation" => dv_int(
            rt.wave2.print_infos.get(&handle).map(|i| i.orientation).unwrap_or(0),
        ),
        "setOrientation:" => {
            if let Some(info) = rt.wave2.print_infos.get_mut(&handle) {
                info.orientation = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "duplex" => dv_int(rt.wave2.print_infos.get(&handle).map(|i| i.duplex).unwrap_or(0)),
        "setDuplex:" => {
            if let Some(info) = rt.wave2.print_infos.get_mut(&handle) {
                info.duplex = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn formatter_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithText:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.kind = 0;
                formatter.text = text_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithMarkupText:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.kind = 1;
                formatter.text = text_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "initWithView:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.kind = 2;
                formatter.view = object_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "text" => DispatchValue::Text(
            rt.wave2.print_formatters.get(&handle).map(|f| f.text.clone()).unwrap_or_default(),
        ),
        "setText:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.text = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "markupText" => DispatchValue::Text(
            rt.wave2.print_formatters.get(&handle).map(|f| f.text.clone()).unwrap_or_default(),
        ),
        "setMarkupText:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.text = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "view" => DispatchValue::Object(
            rt.wave2.print_formatters.get(&handle).map(|f| f.view).unwrap_or(0),
        ),
        "font" => DispatchValue::Object(
            rt.wave2.print_formatters.get(&handle).map(|f| f.font_handle).unwrap_or(0),
        ),
        "setFont:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.font_handle = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "color" => {
            let color = rt.wave2.print_formatters.get(&handle).and_then(|f| f.color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(rt.register_color(CGColor::black())),
            }
        }
        "setColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.color = color;
            }
            DispatchValue::Void
        }
        "textAlignment" => dv_int(
            rt.wave2.print_formatters.get(&handle).map(|f| f.alignment).unwrap_or(0),
        ),
        "setTextAlignment:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.alignment = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "contentInsets" => {
            let (t, l, b, r) = rt
                .wave2
                .print_formatters
                .get(&handle)
                .map(|f| f.content_insets)
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            DispatchValue::Insets(t, l, b, r)
        }
        "setContentInsets:" => {
            let insets = match args.first() {
                Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.content_insets = insets;
            }
            DispatchValue::Void
        }
        "maximumContentWidth" => DispatchValue::Double(
            rt.wave2.print_formatters.get(&handle).map(|f| f.maximum_content_width).unwrap_or(0.0) as f64,
        ),
        "setMaximumContentWidth:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.maximum_content_width = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "maximumContentHeight" => DispatchValue::Double(
            rt.wave2.print_formatters.get(&handle).map(|f| f.maximum_content_height).unwrap_or(0.0) as f64,
        ),
        "setMaximumContentHeight:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.maximum_content_height = float_arg(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "startPage" => dv_int(
            rt.wave2.print_formatters.get(&handle).map(|f| f.start_page).unwrap_or(0),
        ),
        "setStartPage:" => {
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.start_page = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "perPageContentInsets" => {
            let (t, l, b, r) = rt
                .wave2
                .print_formatters
                .get(&handle)
                .map(|f| f.per_page_content_insets)
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            DispatchValue::Insets(t, l, b, r)
        }
        "setPerPageContentInsets:" => {
            let insets = match args.first() {
                Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            if let Some(formatter) = rt.wave2.print_formatters.get_mut(&handle) {
                formatter.per_page_content_insets = insets;
            }
            DispatchValue::Void
        }
        "pageCount" => {
            let formatter = rt.wave2.print_formatters.get(&handle).cloned().unwrap_or_default();
            let pages = if formatter.text.is_empty() {
                0
            } else {
                let font = CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false);
                let lines = text::wrap_text(&formatter.text, &font, 468.0);
                (lines.len() as i64 + 44) / 45
            };
            dv_int(pages.max(0))
        }
        "rectForPageAtIndex:" => DispatchValue::Rect(CGRect::new(72.0, 72.0, 468.0, 648.0)),
        "drawInRect:forPageAtIndex:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn doc_interaction_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let doc_id = DocumentInteractionId(handle as u32);
    let result = match selector {
        "initWithURL:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.url = text_arg(args, 0);
                doc.name = doc
                    .url
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string();
            }
            DispatchValue::Object(handle)
        }
        "URL" => DispatchValue::Text(
            rt.document_interactions.get(&doc_id).map(|d| d.url.clone()).unwrap_or_default(),
        ),
        "setURL:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.url = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "UTI" => {
            let uti = rt
                .wave2
                .doc_interactions
                .get(&handle)
                .map(|d| d.uti.clone())
                .unwrap_or_default();
            if uti.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(uti)
            }
        }
        "setUTI:" => {
            if let Some(doc) = rt.wave2.doc_interactions.get_mut(&handle) {
                doc.uti = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "name" => {
            let name = rt.document_interactions.get(&doc_id).map(|d| d.name.clone()).unwrap_or_default();
            if name.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(name)
            }
        }
        "setName:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.name = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2.doc_interactions.get(&handle).map(|d| d.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(doc) = rt.wave2.doc_interactions.get_mut(&handle) {
                doc.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "annotation" => DispatchValue::Object(0),
        "setAnnotation:" => DispatchValue::Void,
        "presentPreviewAnimated:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.preview_shown = true;
            }
            dv_int(1)
        }
        "presentOpenInMenu" => {
            if let Some(state) = rt.document_interactions.get_mut(&DocumentInteractionId(handle as u32)) {
                state.open_in_shown = true;
            }
            dv_int(1)
        }
        "presentOpenInMenuFromRect:inView:animated:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.open_in_shown = true;
            }
            dv_int(1)
        }
        "presentOpenInMenuFromBarButtonItem:animated:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.open_in_shown = true;
            }
            dv_int(1)
        }
        "presentOptionsMenuFromRect:inView:animated:" => dv_int(1),
        "presentOptionsMenuFromBarButtonItem:animated:" => dv_int(1),
        "dismissPreviewAnimated:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.preview_shown = false;
            }
            DispatchValue::Void
        }
        "dismissMenuAnimated:" => {
            if let Some(doc) = rt.document_interactions.get_mut(&doc_id) {
                doc.open_in_shown = false;
            }
            DispatchValue::Void
        }
        "icons" => DispatchValue::Objects(Vec::new()),
        "gestureRecognizers" => DispatchValue::Objects(Vec::new()),
        _ => return None,
    };
    Some(Ok(result))
}

fn misc_controller_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTerm:" => {
            if let Some(state) = rt.reference_libraries.get_mut(&ReferenceLibraryId(cid.0)) {
                state.term = text_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "term" => {
            let term = rt
                .reference_libraries
                .get(&ReferenceLibraryId(cid.0))
                .map(|s| s.term.clone())
                .unwrap_or_default();
            if term.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(term)
            }
        }
        "initWithPreparationHandler:" => DispatchValue::Object(cid.0 as u64),
        "available" => dv_int(i64::from(
            rt.cloud_sharing.get(&CloudSharingId(cid.0)).map(|s| s.available).unwrap_or(true),
        )),
        "shareTitle" => {
            let title = rt
                .cloud_sharing
                .get(&CloudSharingId(cid.0))
                .map(|s| s.share_title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setShareTitle:" => {
            if let Some(state) = rt.cloud_sharing.get_mut(&CloudSharingId(cid.0)) {
                state.share_title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(rt.controller_ext(cid).misc_delegate),
        "setDelegate:" => {
            rt.controller_ext_mut(cid).misc_delegate = ref_arg(args, 0);
            DispatchValue::Void
        }
        "initForOpeningContentTypes:" => {
            if let Some(browser) = rt.document_browsers.get_mut(&DocumentBrowserId(cid.0)) {
                browser.allowed_types = texts_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "allowsDocumentCreation" => dv_int(i64::from(
            rt.document_browsers
                .get(&DocumentBrowserId(cid.0))
                .map(|b| b.allows_create)
                .unwrap_or(false),
        )),
        "setAllowsDocumentCreation:" => {
            if let Some(browser) = rt.document_browsers.get_mut(&DocumentBrowserId(cid.0)) {
                browser.allows_create = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "allowsPickingMultipleItems" => dv_int(0),
        "setAllowsPickingMultipleItems:" => DispatchValue::Void,
        "browserUserInterfaceStyle" => dv_int(0),
        "setBrowserUserInterfaceStyle:" => DispatchValue::Void,
        "shouldShowFileExtensions" => dv_int(0),
        "setShouldShowFileExtensions:" => DispatchValue::Void,
        "directoryURL" => DispatchValue::Object(0),
        "setDirectoryURL:" => DispatchValue::Void,
        "additionalLeadingNavigationBarButtonItems" => DispatchValue::Objects(Vec::new()),
        "setAdditionalLeadingNavigationBarButtonItems:" => DispatchValue::Void,
        "additionalTrailingNavigationBarButtonItems" => DispatchValue::Objects(Vec::new()),
        "setAdditionalTrailingNavigationBarButtonItems:" => DispatchValue::Void,
        "customActions" => DispatchValue::Objects(Vec::new()),
        "setCustomActions:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}


// ---------------------------------------------------------------
// Renderers (image / PDF)
// ---------------------------------------------------------------

/// Begin an image renderer context; returns the context
/// handle the actions block receives.
pub fn image_renderer_begin(rt: &mut UIKitRuntime, renderer: u64) -> u64 {
    let state = rt.wave2.renderers.get(&renderer).cloned().unwrap_or_default();
    let size = if state.size.0 > 0.0 {
        CGSize::new(state.size.0, state.size.1)
    } else {
        CGSize::new(100.0, 100.0)
    };
    graphics_begin_image(rt, size, state.opaque, state.scale);
    rt.alloc_aux("UIGraphicsImageRendererContext")
}

/// Finish an image renderer context into an image handle.
pub fn image_renderer_finish(rt: &mut UIKitRuntime) -> u64 {
    graphics_end_image(rt)
}

/// Begin a PDF renderer context.
pub fn pdf_renderer_begin(rt: &mut UIKitRuntime, renderer: u64) -> u64 {
    let state = rt.wave2.renderers.get(&renderer).cloned().unwrap_or_default();
    let size = if state.size.0 > 0.0 {
        state.size
    } else {
        (612.0, 792.0)
    };
    rt.wave2.pdf_stack.push(PdfState {
        pages: Vec::new(),
        current: None,
        page_size: size,
        to_file: String::new(),
        data_target: 0,
        destinations: Vec::new(),
    });
    pdf_begin_page(rt, size);
    rt.alloc_aux("UIGraphicsPDFRendererContext")
}

fn pdf_begin_page(rt: &mut UIKitRuntime, size: (f32, f32)) {
    if let Some(pdf) = rt.wave2.pdf_stack.last_mut() {
        if let Some(current) = pdf.current.take() {
            pdf.pages.push(current);
        }
        pdf.page_size = size;
        if let Ok(mut context) = CGContext::new(size.0 as usize, size.1 as usize) {
            context.set_fill_color(CGColor::white());
            context.fill_rect(CGRect::new(0.0, 0.0, size.0, size.1));
            pdf.current = Some(context);
        }
    }
}

/// Finish a PDF renderer context into PDF bytes (each page
/// embedded as a JPEG image).
pub fn pdf_renderer_finish(rt: &mut UIKitRuntime) -> Vec<u8> {
    let Some(mut pdf) = rt.wave2.pdf_stack.pop() else {
        return Vec::new();
    };
    if let Some(current) = pdf.current.take() {
        pdf.pages.push(current);
    }
    write_pdf(&pdf.pages, pdf.page_size)
}

fn write_pdf(pages: &[CGContext], page_size: (f32, f32)) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut offsets: Vec<usize> = Vec::new();
    let push_obj = |out: &mut Vec<u8>, offsets: &mut Vec<usize>, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    out.extend_from_slice(b"%PDF-1.4\n");
    // Object 1: catalog; 2: pages; then per page: page, content, image.
    let page_count = pages.len();
    let kids: Vec<String> = (0..page_count).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    push_obj(&mut out, &mut offsets, b"<< /Type /Catalog /Pages 2 0 R >>");
    push_obj(
        &mut out,
        &mut offsets,
        format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), page_count).as_bytes(),
    );
    for (index, page) in pages.iter().enumerate() {
        let page_obj = 3 + index * 3;
        let content_obj = page_obj + 1;
        let image_obj = page_obj + 2;
        push_obj(
            &mut out,
            &mut offsets,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents {} 0 R /Resources << /XObject << /Im{} {} 0 R >> >> >>",
                page_size.0 as i64, page_size.1 as i64, content_obj, index, image_obj
            )
            .as_bytes(),
        );
        let content = format!(
            "q {} 0 0 {} 0 0 cm /Im{} Do Q",
            page_size.0 as i64, page_size.1 as i64, index
        );
        push_obj(
            &mut out,
            &mut offsets,
            format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content).as_bytes(),
        );
        let jpeg = CGImage::from_context(page).to_jpeg_bytes(0.9);
        let mut image_obj_body = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            page.width,
            page.height,
            jpeg.len()
        )
        .into_bytes();
        image_obj_body.extend_from_slice(&jpeg);
        image_obj_body.extend_from_slice(b"\nendstream");
        push_obj(&mut out, &mut offsets, &image_obj_body);
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            offsets.len() + 1,
            xref
        )
        .as_bytes(),
    );
    out
}

fn renderer_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithSize:" => {
            let size = match args.first() {
                Some(DispatchArg::Size(s)) => *s,
                _ => CGSize::new(0.0, 0.0),
            };
            if let Some(renderer) = rt.wave2.renderers.get_mut(&handle) {
                renderer.size = (size.width, size.height);
                renderer.scale = 3.0;
            }
            DispatchValue::Object(handle)
        }
        "initWithBounds:" => {
            let bounds = rect_arg(args, 0);
            if let Some(renderer) = rt.wave2.renderers.get_mut(&handle) {
                renderer.size = (bounds.size.width, bounds.size.height);
                renderer.scale = 3.0;
            }
            DispatchValue::Object(handle)
        }
        "initWithSize:format:" | "initWithBounds:format:" => {
            let size = match args.first() {
                Some(DispatchArg::Size(s)) => (s.width, s.height),
                Some(DispatchArg::Rect(r)) => (r.size.width, r.size.height),
                _ => (0.0, 0.0),
            };
            if let Some(renderer) = rt.wave2.renderers.get_mut(&handle) {
                renderer.size = size;
                renderer.scale = 3.0;
            }
            DispatchValue::Object(handle)
        }
        "format" => {
            let format = rt.alloc_aux("UIGraphicsImageRendererFormat");
            DispatchValue::Object(format)
        }
        "imageWithActions:" => {
            // The bridge runs the actions block between begin
            // and finish; host-only calls produce the blank
            // image the context holds.
            let context = image_renderer_begin(rt, handle);
            let block = object_arg(args, 0);
            if block != 0 {
                rt.wave2.pending_events.push(Wave2Event::BlockWithArg {
                    block,
                    arg: context,
                });
            }
            DispatchValue::Object(image_renderer_finish(rt))
        }
        "pdfDataWithActions:" => {
            let context = pdf_renderer_begin(rt, handle);
            let block = object_arg(args, 0);
            if block != 0 {
                rt.wave2.pending_events.push(Wave2Event::BlockWithArg {
                    block,
                    arg: context,
                });
            }
            DispatchValue::Data(pdf_renderer_finish(rt))
        }
        "runDrawingActions:" => {
            let context = image_renderer_begin(rt, handle);
            let block = object_arg(args, 0);
            if block != 0 {
                rt.wave2.pending_events.push(Wave2Event::BlockWithArg {
                    block,
                    arg: context,
                });
            }
            let _ = image_renderer_finish(rt);
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn renderer_context_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "cgContext" => DispatchValue::Object(handle),
        "currentImage" => {
            let snapshot = rt
                .wave2
                .graphics_stack
                .last()
                .map(CGImage::from_context);
            let image = match snapshot {
                Some(image) => rt.register_image(ImageState {
                    image,
                    scale: 3.0,
                    orientation: 0,
                    rendering_mode: 0,
                    cap_insets: (0.0, 0.0, 0.0, 0.0),
                    resizing_mode: 0,
                    alignment_insets: (0.0, 0.0, 0.0, 0.0),
                    symbol: None,
                    tint: None,
                    name: String::new(),
                }),
                None => 0,
            };
            DispatchValue::Object(image)
        }
        "format" => DispatchValue::Object(rt.alloc_aux("UIGraphicsImageRendererFormat")),
        "beginPage" => {
            let size = rt
                .wave2
                .pdf_stack
                .last()
                .map(|p| p.page_size)
                .unwrap_or((612.0, 792.0));
            pdf_begin_page(rt, size);
            DispatchValue::Void
        }
        "beginPageWithBounds:pageInfo:" => {
            let bounds = rect_arg(args, 0);
            pdf_begin_page(rt, (bounds.size.width, bounds.size.height));
            DispatchValue::Void
        }
        "setURL:forRect:" => DispatchValue::Void,
        "addDestinationNamed:atPoint:" => {
            let name = text_arg(args, 0);
            let point = point_arg(args, 1);
            if let Some(pdf) = rt.wave2.pdf_stack.last_mut() {
                pdf.destinations.push((name, point.x, point.y));
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn renderer_format_dispatch(_rt: &mut UIKitRuntime, _handle: u64, selector: &str, _args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "scale" => DispatchValue::Double(3.0),
        "setScale:" => DispatchValue::Void,
        "opaque" => dv_int(0),
        "setOpaque:" => DispatchValue::Void,
        "preferredRange" => dv_int(0),
        "setPreferredRange:" => DispatchValue::Void,
        "bounds" => DispatchValue::Rect(main_screen_bounds()),
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Accessibility elements and actions
// ---------------------------------------------------------------

fn accessibility_element_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithAccessibilityContainer:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.container = object_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "accessibilityContainer" => DispatchValue::Object(
            rt.wave2.accessibility_elements.get(&handle).map(|e| e.container).unwrap_or(0),
        ),
        "setAccessibilityContainer:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.container = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityFrame" => DispatchValue::Rect(
            rt.wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.frame)
                .unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)),
        ),
        "setAccessibilityFrame:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.frame = rect_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityLabel" => {
            let label = rt
                .wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.label.clone())
                .unwrap_or_default();
            if label.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(label)
            }
        }
        "setAccessibilityLabel:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.label = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityValue" => {
            let value = rt
                .wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.value.clone())
                .unwrap_or_default();
            if value.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(value)
            }
        }
        "setAccessibilityValue:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.value = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityTraits" => dv_int(
            rt.wave2.accessibility_elements.get(&handle).map(|e| e.traits as i64).unwrap_or(0),
        ),
        "setAccessibilityTraits:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.traits = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "accessibilityHint" => {
            let hint = rt
                .wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.hint.clone())
                .unwrap_or_default();
            if hint.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(hint)
            }
        }
        "setAccessibilityHint:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.hint = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityIdentifier" => {
            let identifier = rt
                .wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "setAccessibilityIdentifier:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.identifier = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityLanguage" => {
            let language = rt
                .wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.language.clone())
                .unwrap_or_default();
            if language.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(language)
            }
        }
        "setAccessibilityLanguage:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.language = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityCustomActions" => DispatchValue::Objects(
            rt.wave2
                .accessibility_elements
                .get(&handle)
                .map(|e| e.custom_actions.clone())
                .unwrap_or_default(),
        ),
        "setAccessibilityCustomActions:" => {
            if let Some(element) = rt.wave2.accessibility_elements.get_mut(&handle) {
                element.custom_actions = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityActivate" => dv_int(0),
        "accessibilityIncrement" | "accessibilityDecrement" => DispatchValue::Void,
        "accessibilityScroll:" => dv_int(0),
        "accessibilityPerformEscape" => dv_int(0),
        "accessibilityPerformMagicTap" => dv_int(0),
        "accessibilityElementDidBecomeFocused" | "accessibilityElementDidLoseFocus" => {
            DispatchValue::Void
        }
        "isAccessibilityElement" => dv_int(1),
        "setIsAccessibilityElement:" => DispatchValue::Void,
        "accessibilityElementsHidden" => dv_int(0),
        "setAccessibilityElementsHidden:" => DispatchValue::Void,
        "shouldGroupAccessibilityChildren" => dv_int(0),
        "setShouldGroupAccessibilityChildren:" => DispatchValue::Void,
        "accessibilityNavigationStyle" => dv_int(0),
        "setAccessibilityNavigationStyle:" => DispatchValue::Void,
        "accessibilityActivationPoint" => DispatchValue::Point(CGPoint::new(0.0, 0.0)),
        "setAccessibilityActivationPoint:" => DispatchValue::Void,
        "accessibilityPath" => DispatchValue::Object(0),
        "setAccessibilityPath:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

fn accessibility_action_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithName:target:selector:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.name = text_arg(args, 0);
                action.target = ref_arg(args, 1);
                action.action = text_arg(args, 2);
            }
            DispatchValue::Object(handle)
        }
        "initWithName:actionHandler:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.name = text_arg(args, 0);
                action.handler_block = object_arg(args, 1);
            }
            DispatchValue::Object(handle)
        }
        "name" => DispatchValue::Text(
            rt.wave2.accessibility_actions.get(&handle).map(|a| a.name.clone()).unwrap_or_default(),
        ),
        "setName:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.name = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "target" => ref_value(
            rt.wave2.accessibility_actions.get(&handle).map(|a| a.target).unwrap_or_default(),
        ),
        "setTarget:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.target = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selector" => {
            let action = rt
                .wave2
                .accessibility_actions
                .get(&handle)
                .map(|a| a.action.clone())
                .unwrap_or_default();
            if action.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(action)
            }
        }
        "setSelector:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.action = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "actionHandler" => DispatchValue::Object(
            rt.wave2.accessibility_actions.get(&handle).map(|a| a.handler_block).unwrap_or(0),
        ),
        "setActionHandler:" => {
            if let Some(action) = rt.wave2.accessibility_actions.get_mut(&handle) {
                action.handler_block = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Setup and entry points
// ---------------------------------------------------------------

pub fn setup_view_state(rt: &mut UIKitRuntime, view: ViewId, class_name: &str) {
    if rt.class_inherits(class_name, "UIVisualEffectView") {
        if !rt.visual_effect_views.contains_key(&view) {
            let content = rt.alloc_view("UIView").unwrap_or(ViewId(0));
            let _ = rt.insert_subview(view, content, i64::MAX);
            rt.visual_effect_views
                .insert(view, UIVisualEffectView::new(view, None, content));
        }
    }
}

pub fn setup_aux_state(rt: &mut UIKitRuntime, handle: u64, class_name: &str) {
    if rt.class_inherits(class_name, "UIGestureRecognizer") {
        rt.wave2
            .gesture_ext
            .entry(gesture_key(handle))
            .or_insert_with(GestureExt::default);
    }
    if rt.class_inherits(class_name, "UIMenuElement") {
        rt.wave2
            .menu_elements
            .entry(handle)
            .or_insert_with(MenuElementState::default);
    }
    if rt.class_inherits(class_name, "UIContextMenuConfiguration") {
        rt.wave2.menu_elements.entry(handle).or_insert(MenuElementState {
            kind: 5,
            ..MenuElementState::default()
        });
    }
    if rt.class_inherits(class_name, "UITraitCollection") {
        rt.wave2.trait_objects.entry(handle).or_insert_with(TraitState::default);
    }
    if rt.class_inherits(class_name, "UIPasteboard") {
        rt.wave2.pasteboards.entry(handle).or_insert_with(PasteboardState::default);
    }
    if rt.class_inherits(class_name, "UIBezierPath") {
        rt.wave2.paths.entry(handle).or_insert_with(PathState::default);
    }
    if rt.class_inherits(class_name, "NSLayoutConstraint") {
        rt.wave2.constraints.entry(handle).or_insert(ConstraintState {
            first: AnchorState {
                owner: AnchorOwner::View(ViewId(0)),
                attribute: 0,
            },
            relation: 0,
            second: None,
            multiplier: 1.0,
            constant: 0.0,
            priority: 1000.0,
            active: false,
            identifier: String::new(),
        });
    }
    if rt.class_inherits(class_name, "UILayoutGuide") {
        rt.wave2.guides.entry(handle).or_insert_with(GuideState::default);
    }
    if rt.class_inherits(class_name, "NSLayoutAnchor") {
        rt.wave2.anchors.entry(handle).or_insert(AnchorState {
            owner: AnchorOwner::View(ViewId(0)),
            attribute: 0,
        });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutDimension") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::Dimension { kind: 0, value: 0.0 });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutSize") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::Size { width: 0, height: 0 });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutGroup") {
        rt.wave2.layout_objects.entry(handle).or_insert(LayoutObjectState::Group {
            direction: 0,
            size: 0,
            items: Vec::new(),
            count: 0,
            spacing: 0,
            insets: (0.0, 0.0, 0.0, 0.0),
        });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutSupplementaryItem") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::Supplementary {
                size: 0,
                kind: String::new(),
                alignment: 0,
                offsets: (0.0, 0.0),
            });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutItem") {
        rt.wave2.layout_objects.entry(handle).or_insert(LayoutObjectState::Item {
            size: 0,
            insets: (0.0, 0.0, 0.0, 0.0),
            supplementary: Vec::new(),
        });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutSection") {
        rt.wave2.layout_objects.entry(handle).or_insert(LayoutObjectState::Section {
            group: 0,
            insets: (0.0, 0.0, 0.0, 0.0),
            spacing: 0.0,
            supplementary: Vec::new(),
            decoration: Vec::new(),
            orthogonal: 0,
        });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutAnchor") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::Anchor {
                edges: 0,
                offset: (0.0, 0.0),
            });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutSpacing") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::Spacing { kind: 0, value: 0.0 });
    }
    if rt.class_inherits(class_name, "NSCollectionLayoutEdgeSpacing") {
        rt.wave2
            .layout_objects
            .entry(handle)
            .or_insert(LayoutObjectState::EdgeSpacing {
                leading: 0,
                top: 0,
                trailing: 0,
                bottom: 0,
            });
    }
    if rt.class_inherits(class_name, "UITouch") {
        rt.wave2.touches.entry(handle).or_insert_with(TouchState::default);
    }
    if rt.class_inherits(class_name, "UIPress") {
        rt.wave2.touches.entry(handle).or_insert(TouchState {
            touch_type: 3,
            ..TouchState::default()
        });
    }
    if rt.class_inherits(class_name, "UISceneSession") {
        rt.wave2.scenes.entry(handle).or_insert_with(SceneState::default);
    }
    if rt.class_inherits(class_name, "UIResponder") {
        rt.wave2
            .responder_objects
            .entry(handle)
            .or_insert_with(ResponderState::default);
    }
    if rt.class_inherits(class_name, "UIEvent") {
        rt.wave2.events.entry(handle).or_insert_with(EventState::default);
    }
    if rt.class_inherits(class_name, "UIFeedbackGenerator") {
        rt.wave2.feedback.entry(handle).or_insert(0);
    }
    if rt.class_inherits(class_name, "UIVisualEffect") {
        let kind = if rt.class_inherits(class_name, "UIVibrancyEffect") {
            1
        } else if rt.class_inherits(class_name, "UIGlassEffect") {
            2
        } else {
            0
        };
        rt.wave2.effects.entry(handle).or_insert(EffectState {
            kind,
            ..Default::default()
        });
    }
    if rt.class_inherits(class_name, "UIMotionEffect") {
        rt.wave2
            .motion_effects
            .entry(handle)
            .or_insert_with(MotionEffectState::default);
    }
    if rt.class_inherits(class_name, "UIViewPropertyAnimator") {
        rt.wave2.animators.entry(handle).or_insert_with(AnimatorState::default);
    }
    if rt.class_inherits(class_name, "UIActivity") {
        rt.wave2
            .activity_objects
            .entry(handle)
            .or_insert_with(ActivityObjectState::default);
    }
    if rt.class_inherits(class_name, "UIApplicationShortcutItem") {
        rt.wave2
            .shortcut_items
            .entry(handle)
            .or_insert_with(ShortcutItemState::default);
    }
    if rt.class_inherits(class_name, "UIPrintInfo") {
        rt.wave2.print_infos.entry(handle).or_insert_with(PrintInfoState::default);
    }
    if rt.class_inherits(class_name, "UIPrintFormatter") {
        rt.wave2
            .print_formatters
            .entry(handle)
            .or_insert_with(FormatterState::default);
    }
    if rt.class_inherits(class_name, "UIGraphicsRenderer") {
        let kind = if rt.class_inherits(class_name, "UIGraphicsPDFRenderer") {
            1
        } else {
            0
        };
        rt.wave2.renderers.entry(handle).or_insert(RendererState {
            kind,
            scale: 3.0,
            ..Default::default()
        });
    }
    if rt.class_inherits(class_name, "UIAccessibilityElement") {
        rt.wave2
            .accessibility_elements
            .entry(handle)
            .or_insert_with(AccessibilityElementState::default);
    }
    if rt.class_inherits(class_name, "UIAccessibilityCustomAction") {
        rt.wave2
            .accessibility_actions
            .entry(handle)
            .or_insert_with(AccessibilityActionState::default);
    }
    if rt.class_inherits(class_name, "UIScene") {
        rt.wave2.scenes.entry(handle).or_insert_with(SceneState::default);
    }
}

pub fn dispatch_class(rt: &mut UIKitRuntime, class_name: &str, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    // UIView class methods (animations, appearance).
    if rt.class_inherits(class_name, "UIView") {
        if let Some(result) = view_class_dispatch(rt, selector, args) {
            return Some(result);
        }
        // Appearance proxies for any view class.
        if selector == "appearance"
            || selector == "appearanceWhenContainedInInstancesOfClasses:"
            || selector == "appearanceForTraitCollection:"
            || selector == "appearanceForTraitCollection:whenContainedInInstancesOfClasses:"
        {
            let handle = rt.alloc_aux("UIAppearance");
            rt.wave2.appearance_proxies.insert(
                handle,
                AppearanceProxy {
                    class_name: class_name.to_string(),
                    trait_collection: if selector.contains("TraitCollection") {
                        object_arg(args, 0)
                    } else {
                        0
                    },
                    containment: Vec::new(),
                },
            );
            return Some(Ok(DispatchValue::Object(handle)));
        }
    }
    let result = match (class_name, selector) {
        ("UIApplication", "sharedApplication") => DispatchValue::Object(APP_HANDLE),
        ("UIDevice", "currentDevice") => DispatchValue::Object(DEVICE_HANDLE),
        ("UIScreen", "mainScreen") => DispatchValue::Object(MAIN_SCREEN_HANDLE),
        ("UIScreen", "screens") => DispatchValue::Objects(vec![MAIN_SCREEN_HANDLE]),
        ("UIPasteboard", "generalPasteboard") => DispatchValue::Object(GENERAL_PASTEBOARD_HANDLE),
        ("UIPasteboard", "pasteboardWithName:create:") => {
            let name = text_arg(args, 0);
            let existing = rt
                .wave2
                .pasteboards
                .iter()
                .find(|(_, p)| p.name == name)
                .map(|(h, _)| *h);
            match existing {
                Some(handle) => DispatchValue::Object(handle),
                None => {
                    if bool_arg(args, 1) {
                        let handle = rt.alloc_aux("UIPasteboard");
                        rt.wave2.pasteboards.insert(
                            handle,
                            PasteboardState {
                                name,
                                ..Default::default()
                            },
                        );
                        DispatchValue::Object(handle)
                    } else {
                        DispatchValue::Object(0)
                    }
                }
            }
        }
        ("UIPasteboard", "pasteboardWithUniqueName") => {
            let handle = rt.alloc_aux("UIPasteboard");
            rt.wave2.pasteboards.insert(
                handle,
                PasteboardState {
                    name: format!("unique-{handle}"),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIPasteboard", "removePasteboardWithName:") => {
            let name = text_arg(args, 0);
            rt.wave2.pasteboards.retain(|_, p| p.name != name);
            DispatchValue::Void
        }
        ("UITraitCollection", "currentTraitCollection") => DispatchValue::Object(current_traits(rt)),
        ("UITraitCollection", "systemTraitsAffectingColorAppearance") => {
            DispatchValue::Object(current_traits(rt))
        }
        ("UITraitCollection", "traitCollectionWithUserInterfaceStyle:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    style: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithHorizontalSizeClass:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    horizontal_size: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithVerticalSizeClass:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    vertical_size: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithDisplayScale:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    display_scale: float_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithUserInterfaceIdiom:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    idiom: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithLayoutDirection:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    layout_direction: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithPreferredContentSizeCategory:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    content_size_category: text_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithAccessibilityContrast:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    accessibility_contrast: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithLegibilityWeight:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    legibility_weight: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithUserInterfaceLevel:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    interface_level: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithForceTouchCapability:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    force_touch: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithDisplayGamut:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.wave2.trait_objects.insert(
                handle,
                TraitState {
                    display_gamut: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UITraitCollection", "traitCollectionWithTraitsFromCollections:") => {
            let handle = rt.alloc_aux("UITraitCollection");
            rt.setup_aux_state(handle, "UITraitCollection");
            let _ = trait_dispatch(rt, handle, "initWithTraitsFromCollections:", args);
            DispatchValue::Object(handle)
        }
        ("UIMenu", "menuWithTitle:children:") => {
            let handle = rt.alloc_aux("UIMenu");
            rt.setup_aux_state(handle, "UIMenu");
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.kind = 1;
                menu.title = text_arg(args, 0);
                menu.children = objects_arg(args, 1);
            }
            DispatchValue::Object(handle)
        }
        ("UIMenu", "menuWithTitle:image:identifier:options:children:") => {
            let handle = rt.alloc_aux("UIMenu");
            rt.setup_aux_state(handle, "UIMenu");
            let _ = menu_dispatch(rt, handle, "initWithTitle:image:identifier:options:children:", args);
            DispatchValue::Object(handle)
        }
        ("UIMenu", "menuWithChildren:") => {
            let handle = rt.alloc_aux("UIMenu");
            rt.setup_aux_state(handle, "UIMenu");
            if let Some(menu) = rt.wave2.menu_elements.get_mut(&handle) {
                menu.kind = 1;
                menu.children = objects_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        ("UIAction", "actionWithTitle:image:identifier:handler:") => {
            let handle = rt.alloc_aux("UIAction");
            rt.setup_aux_state(handle, "UIAction");
            let _ = menu_dispatch(rt, handle, "initWithTitle:image:identifier:handler:", args);
            DispatchValue::Object(handle)
        }
        ("UIAction", "actionWithHandler:") => {
            let handle = rt.alloc_aux("UIAction");
            rt.setup_aux_state(handle, "UIAction");
            if let Some(action) = rt.wave2.menu_elements.get_mut(&handle) {
                action.kind = 0;
                action.handler_block = object_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        ("UICommand", "commandWithTitle:image:action:propertyList:") => {
            let handle = rt.alloc_aux("UICommand");
            rt.setup_aux_state(handle, "UICommand");
            let _ = menu_dispatch(rt, handle, "initWithTitle:image:action:propertyList:", args);
            DispatchValue::Object(handle)
        }
        ("UICommand", "commandWithTitle:action:") => {
            let handle = rt.alloc_aux("UICommand");
            rt.setup_aux_state(handle, "UICommand");
            if let Some(command) = rt.wave2.menu_elements.get_mut(&handle) {
                command.kind = 3;
                command.title = text_arg(args, 0);
                command.action = text_arg(args, 1);
            }
            DispatchValue::Object(handle)
        }
        ("UIKeyCommand", "keyCommandWithInput:modifierFlags:action:") => {
            let handle = rt.alloc_aux("UIKeyCommand");
            rt.setup_aux_state(handle, "UIKeyCommand");
            let _ = menu_dispatch(rt, handle, "initWithInput:modifierFlags:action:", args);
            DispatchValue::Object(handle)
        }
        ("UIKeyCommand", "keyCommandWithTitle:input:modifierFlags:action:") => {
            let handle = rt.alloc_aux("UIKeyCommand");
            rt.setup_aux_state(handle, "UIKeyCommand");
            let _ = menu_dispatch(rt, handle, "initWithTitle:input:modifierFlags:action:", args);
            DispatchValue::Object(handle)
        }
        ("UIDeferredMenuElement", "deferredMenuElementWithProvider:") => {
            let handle = rt.alloc_aux("UIDeferredMenuElement");
            rt.setup_aux_state(handle, "UIDeferredMenuElement");
            let _ = menu_dispatch(rt, handle, "initWithElementProvider:", args);
            DispatchValue::Object(handle)
        }
        ("UIContextMenuConfiguration", "configurationWithIdentifier:previewProvider:actionProvider:") => {
            let handle = rt.alloc_aux("UIContextMenuConfiguration");
            rt.setup_aux_state(handle, "UIContextMenuConfiguration");
            let _ = menu_dispatch(rt, handle, "initWithIdentifier:previewProvider:actionProvider:", args);
            DispatchValue::Object(handle)
        }
        ("NSLayoutConstraint", "constraintWithItem:attribute:relatedBy:toItem:attribute:multiplier:constant:") => {
            let handle = rt.alloc_aux("NSLayoutConstraint");
            rt.setup_aux_state(handle, "NSLayoutConstraint");
            let _ = constraint_dispatch(rt, handle, selector, args);
            DispatchValue::Object(handle)
        }
        ("NSLayoutConstraint", "activateConstraints:") => {
            for handle in objects_arg(args, 0) {
                set_constraint_active(rt, handle, true);
            }
            DispatchValue::Void
        }
        ("NSLayoutConstraint", "deactivateConstraints:") => {
            for handle in objects_arg(args, 0) {
                set_constraint_active(rt, handle, false);
            }
            DispatchValue::Void
        }
        ("NSLayoutConstraint", "constraintsWithVisualFormat:options:metrics:views:") => {
            let format = text_arg(args, 0);
            let views = objects_arg(args, 3);
            let names = texts_arg(args, 3);
            DispatchValue::Objects(parse_visual_format(rt, &format, &names, &views))
        }
        ("NSCollectionLayoutDimension", "absoluteDimension:") => {
            DispatchValue::Object(make_dimension(rt, 0, float_arg(args, 0)))
        }
        ("NSCollectionLayoutDimension", "fractionalWidthDimension:") => {
            DispatchValue::Object(make_dimension(rt, 1, float_arg(args, 0)))
        }
        ("NSCollectionLayoutDimension", "fractionalHeightDimension:") => {
            DispatchValue::Object(make_dimension(rt, 3, float_arg(args, 0)))
        }
        ("NSCollectionLayoutDimension", "estimatedDimension:") => {
            DispatchValue::Object(make_dimension(rt, 2, float_arg(args, 0)))
        }
        ("NSCollectionLayoutSize", "sizeWithWidthDimension:heightDimension:") => {
            DispatchValue::Object(make_size(rt, object_arg(args, 0), object_arg(args, 1)))
        }
        ("NSCollectionLayoutItem", "itemWithLayoutSize:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutItem");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Item {
                    size: object_arg(args, 0),
                    insets: (0.0, 0.0, 0.0, 0.0),
                    supplementary: Vec::new(),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutItem", "itemWithLayoutSize:supplementaryItems:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutItem");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Item {
                    size: object_arg(args, 0),
                    insets: (0.0, 0.0, 0.0, 0.0),
                    supplementary: objects_arg(args, 1),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutGroup", "horizontalGroupWithLayoutSize:subitems:")
        | ("NSCollectionLayoutGroup", "verticalGroupWithLayoutSize:subitems:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutGroup");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Group {
                    direction: i64::from(selector.starts_with("vertical")),
                    size: object_arg(args, 0),
                    items: objects_arg(args, 1),
                    count: 0,
                    spacing: 0,
                    insets: (0.0, 0.0, 0.0, 0.0),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutGroup", "horizontalGroupWithLayoutSize:repeatingSubitem:count:")
        | ("NSCollectionLayoutGroup", "verticalGroupWithLayoutSize:repeatingSubitem:count:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutGroup");
            let item = object_arg(args, 1);
            let count = int_arg(args, 2);
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Group {
                    direction: i64::from(selector.starts_with("vertical")),
                    size: object_arg(args, 0),
                    items: vec![item],
                    count,
                    spacing: 0,
                    insets: (0.0, 0.0, 0.0, 0.0),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutSection", "sectionWithGroup:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutSection");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Section {
                    group: object_arg(args, 0),
                    insets: (0.0, 0.0, 0.0, 0.0),
                    spacing: 0.0,
                    supplementary: Vec::new(),
                    decoration: Vec::new(),
                    orthogonal: 0,
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutSupplementaryItem", "supplementaryItemWithLayoutSize:elementKind:containerAnchor:")
        | ("NSCollectionLayoutSupplementaryItem", "supplementaryItemWithLayoutSize:elementKind:itemAnchor:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutSupplementaryItem");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Supplementary {
                    size: object_arg(args, 0),
                    kind: text_arg(args, 1),
                    alignment: 0,
                    offsets: (0.0, 0.0),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutAnchor", "layoutAnchorWithEdges:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutAnchor");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Anchor {
                    edges: int_arg(args, 0) as u64,
                    offset: (0.0, 0.0),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutAnchor", "layoutAnchorWithEdges:absoluteOffset:")
        | ("NSCollectionLayoutAnchor", "layoutAnchorWithEdges:fractionalOffset:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutAnchor");
            let point = point_arg(args, 1);
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Anchor {
                    edges: int_arg(args, 0) as u64,
                    offset: (point.x, point.y),
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutSpacing", "fixedSpacing:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutSpacing");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Spacing {
                    kind: 0,
                    value: float_arg(args, 0) as f32,
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutSpacing", "flexibleSpacing:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutSpacing");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::Spacing {
                    kind: 1,
                    value: float_arg(args, 0) as f32,
                },
            );
            DispatchValue::Object(handle)
        }
        ("NSCollectionLayoutEdgeSpacing", "edgeSpacingForLeading:top:trailing:bottom:") => {
            let handle = rt.alloc_aux("NSCollectionLayoutEdgeSpacing");
            rt.wave2.layout_objects.insert(
                handle,
                LayoutObjectState::EdgeSpacing {
                    leading: object_arg(args, 0),
                    top: object_arg(args, 1),
                    trailing: object_arg(args, 2),
                    bottom: object_arg(args, 3),
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIViewPropertyAnimator", "runningPropertyAnimatorWithDuration:delay:options:animations:completion:") => {
            let handle = rt.alloc_aux("UIViewPropertyAnimator");
            rt.setup_aux_state(handle, "UIViewPropertyAnimator");
            if let Some(animator) = rt.wave2.animators.get_mut(&handle) {
                animator.duration = float_arg(args, 0);
                animator.delay = float_arg(args, 1);
                let block = object_arg(args, 3);
                if block != 0 {
                    animator.animations.push(block);
                }
                let completion = object_arg(args, 4);
                if completion != 0 {
                    animator.completions.push(completion);
                }
            }
            let _ = animator_dispatch(rt, handle, "startAnimation", &[]);
            DispatchValue::Object(handle)
        }
        ("UIViewPropertyAnimator", "propertyAnimatorWithDuration:curve:animations:") => {
            let handle = rt.alloc_aux("UIViewPropertyAnimator");
            rt.setup_aux_state(handle, "UIViewPropertyAnimator");
            let _ = animator_dispatch(rt, handle, "initWithDuration:curve:animations:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPath") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithRect:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            let _ = bezier_dispatch(rt, handle, "initWithRect:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithOvalInRect:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            let _ = bezier_dispatch(rt, handle, "initWithOvalInRect:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithRoundedRect:cornerRadius:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            let _ = bezier_dispatch(rt, handle, "initWithRoundedRect:cornerRadius:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithRoundedRect:byRoundingCorners:cornerRadii:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            let _ = bezier_dispatch(rt, handle, "initWithRoundedRect:byRoundingCorners:cornerRadii:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithArcCenter:radius:startAngle:endAngle:clockwise:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            let _ = bezier_dispatch(rt, handle, "initWithArcCenter:radius:startAngle:endAngle:clockwise:", args);
            DispatchValue::Object(handle)
        }
        ("UIBezierPath", "bezierPathWithCGPath:") => {
            let handle = rt.alloc_aux("UIBezierPath");
            rt.setup_aux_state(handle, "UIBezierPath");
            DispatchValue::Object(handle)
        }
        ("UIBlurEffect", "effectWithStyle:") => {
            let handle = rt.alloc_aux("UIBlurEffect");
            rt.wave2.effects.insert(
                handle,
                EffectState {
                    kind: 0,
                    style: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIVibrancyEffect", "effectForBlurEffect:") => {
            let blur = object_arg(args, 0);
            let style = rt.wave2.effects.get(&blur).map(|e| e.style).unwrap_or(0);
            let handle = rt.alloc_aux("UIVibrancyEffect");
            rt.wave2.effects.insert(
                handle,
                EffectState {
                    kind: 1,
                    style,
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIVibrancyEffect", "effectForBlurEffect:style:") => {
            let blur = object_arg(args, 0);
            let style = rt.wave2.effects.get(&blur).map(|e| e.style).unwrap_or(0);
            let handle = rt.alloc_aux("UIVibrancyEffect");
            rt.wave2.effects.insert(
                handle,
                EffectState {
                    kind: 1,
                    style,
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIGlassEffect", "effectWithStyle:") => {
            let handle = rt.alloc_aux("UIGlassEffect");
            rt.wave2.effects.insert(
                handle,
                EffectState {
                    kind: 2,
                    style: int_arg(args, 0),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UIPrintInteractionController", "sharedPrintController") => {
            let handle = rt.alloc_object("UIPrintInteractionController").unwrap_or(0);
            DispatchValue::Object(handle)
        }
        ("UIPrintInteractionController", "isPrintingAvailable") => dv_int(1),
        ("UIPrintInfo", "printInfo") => {
            let handle = rt.alloc_aux("UIPrintInfo");
            rt.setup_aux_state(handle, "UIPrintInfo");
            DispatchValue::Object(handle)
        }
        ("UIDocumentInteractionController", "interactionControllerWithURL:") => {
            let handle = rt.alloc_object("UIDocumentInteractionController").unwrap_or(0);
            let _ = doc_interaction_dispatch(rt, handle, "initWithURL:", args);
            DispatchValue::Object(handle)
        }
        ("UIReferenceLibraryViewController", "dictionaryHasDefinitionForTerm:") => dv_int(0),
        ("UIFocusSystem", "focusSystemForEnvironment:") => {
            let handle = rt.alloc_aux("UIFocusSystem");
            DispatchValue::Object(handle)
        }
        ("UIGraphicsImageRendererFormat", "defaultFormat") => {
            DispatchValue::Object(rt.alloc_aux("UIGraphicsImageRendererFormat"))
        }
        ("UIGraphicsImageRendererFormat", "formatForTraitCollection:") => {
            DispatchValue::Object(rt.alloc_aux("UIGraphicsImageRendererFormat"))
        }
        ("UIGraphicsPDFRendererFormat", "defaultFormat") => {
            DispatchValue::Object(rt.alloc_aux("UIGraphicsPDFRendererFormat"))
        }
        ("UIGraphicsPDFRendererFormat", "formatForTraitCollection:") => {
            DispatchValue::Object(rt.alloc_aux("UIGraphicsPDFRendererFormat"))
        }
        _ => return None,
    };
    Some(Ok(result))
}

/// A Visual Format Language subset: "H:|-8-[a(==50)]-8-[b]-|"
/// and "V:" forms with superview edges, spacings, and size
/// predicates. Relations >= and <= map to the constraint
/// relations; priorities in parentheses are ignored.
fn parse_visual_format(rt: &mut UIKitRuntime, format: &str, names: &[String], views: &[u64]) -> Vec<u64> {
    let mut out = Vec::new();
    let horizontal = !format.starts_with("V:");
    let body = format.trim_start_matches("H:").trim_start_matches("V:");
    let view_for = |name: &str| -> Option<ViewId> {
        names
            .iter()
            .position(|n| n == name)
            .and_then(|i| views.get(i).copied())
            .map(|v| ViewId(v as u32))
    };
    // Tokenize: |, -N-, [name(pred)], -.
    #[derive(Debug, Clone)]
    enum Token {
        Edge,
        Space(f64),
        View(String, Option<(i64, f64)>),
    }
    let mut tokens: Vec<Token> = Vec::new();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '|' => {
                tokens.push(Token::Edge);
                i += 1;
            }
            '-' => {
                i += 1;
                let mut number = String::new();
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    number.push(chars[i]);
                    i += 1;
                }
                if i < chars.len() && chars[i] == '-' {
                    i += 1;
                }
                tokens.push(Token::Space(number.parse().unwrap_or(8.0)));
            }
            '[' => {
                i += 1;
                let mut name = String::new();
                while i < chars.len() && chars[i] != ']' && chars[i] != '(' {
                    name.push(chars[i]);
                    i += 1;
                }
                let mut predicate = None;
                if i < chars.len() && chars[i] == '(' {
                    i += 1;
                    let mut inner = String::new();
                    while i < chars.len() && chars[i] != ')' {
                        inner.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                    let relation = if inner.starts_with(">=") {
                        1
                    } else if inner.starts_with("<=") {
                        -1
                    } else {
                        0
                    };
                    let digits: String = inner
                        .chars()
                        .filter(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if let Ok(value) = digits.parse::<f64>() {
                        predicate = Some((relation, value));
                    }
                }
                while i < chars.len() && chars[i] != ']' {
                    i += 1;
                }
                i += 1;
                tokens.push(Token::View(name, predicate));
            }
            _ => {
                i += 1;
            }
        }
    }
    let (leading, trailing, size_attr) = if horizontal {
        (1, 2, 7)
    } else {
        (3, 4, 8)
    };
    let mut previous: Option<ViewId> = None;
    let mut pending_space = 0.0f64;
    let mut leading_edge = false;
    for token in tokens {
        match token {
            Token::Edge => {
                if let Some(view) = previous {
                    // view.trailing == superview.trailing - space
                    if let Some(superview) = rt.views.get(&view).and_then(|v| v.superview) {
                        let constraint = make_constraint(
                            rt,
                            AnchorState {
                                owner: AnchorOwner::View(view),
                                attribute: trailing,
                            },
                            0,
                            Some(AnchorState {
                                owner: AnchorOwner::View(superview),
                                attribute: trailing,
                            }),
                            1.0,
                            -pending_space,
                        );
                        out.push(constraint);
                    }
                } else {
                    leading_edge = true;
                }
                pending_space = 0.0;
            }
            Token::Space(space) => {
                pending_space = space;
            }
            Token::View(name, predicate) => {
                let Some(view) = view_for(&name) else {
                    continue;
                };
                if leading_edge {
                    if let Some(superview) = rt.views.get(&view).and_then(|v| v.superview) {
                        let constraint = make_constraint(
                            rt,
                            AnchorState {
                                owner: AnchorOwner::View(view),
                                attribute: leading,
                            },
                            0,
                            Some(AnchorState {
                                owner: AnchorOwner::View(superview),
                                attribute: leading,
                            }),
                            1.0,
                            pending_space,
                        );
                        out.push(constraint);
                    }
                    leading_edge = false;
                } else if let Some(previous) = previous {
                    let constraint = make_constraint(
                        rt,
                        AnchorState {
                            owner: AnchorOwner::View(view),
                            attribute: leading,
                        },
                        0,
                        Some(AnchorState {
                            owner: AnchorOwner::View(previous),
                            attribute: trailing,
                        }),
                        1.0,
                        pending_space,
                    );
                    out.push(constraint);
                }
                if let Some((relation, value)) = predicate {
                    let constraint = make_constraint(
                        rt,
                        AnchorState {
                            owner: AnchorOwner::View(view),
                            attribute: size_attr,
                        },
                        relation,
                        None,
                        1.0,
                        value,
                    );
                    out.push(constraint);
                }
                previous = Some(view);
                pending_space = 0.0;
            }
        }
    }
    out
}

pub fn dispatch_value(rt: &mut UIKitRuntime, _class_name: &str, selector: &str, object: u64, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    if object == APP_HANDLE {
        return app_dispatch(rt, selector, args);
    }
    if object == DEVICE_HANDLE {
        return device_dispatch(rt, selector, args);
    }
    if object == MAIN_SCREEN_HANDLE {
        return screen_dispatch(rt, selector, args);
    }
    if rt.wave2.trait_objects.contains_key(&object) {
        return trait_dispatch(rt, object, selector, args);
    }
    if object == GENERAL_PASTEBOARD_HANDLE || rt.wave2.pasteboards.contains_key(&object) {
        return pasteboard_dispatch(rt, object, selector, args);
    }
    if rt.wave2.gesture_ext.contains_key(&gesture_key(object))
        && rt.wave2.aux_class.get(&object).map(|c| rt.class_inherits(c, "UIGestureRecognizer")).unwrap_or(false)
    {
        return gesture_dispatch(rt, object, selector, args);
    }
    if rt.wave2.menu_elements.contains_key(&object) {
        return menu_dispatch(rt, object, selector, args);
    }
    if rt.wave2.scenes.contains_key(&object) {
        return scene_dispatch(rt, object, selector, args);
    }
    if rt.wave2.coordinate_spaces.contains_key(&object) {
        return space_dispatch(rt, object, selector, args);
    }
    if rt.wave2.anchors.contains_key(&object) {
        return anchor_dispatch(rt, object, selector, args);
    }
    if rt.wave2.constraints.contains_key(&object) {
        return constraint_dispatch(rt, object, selector, args);
    }
    if rt.wave2.guides.contains_key(&object) {
        return guide_dispatch(rt, object, selector, args);
    }
    if rt.wave2.layout_objects.contains_key(&object) {
        return layout_object_dispatch(rt, object, selector, args);
    }
    if rt.wave2.animators.contains_key(&object) {
        return animator_dispatch(rt, object, selector, args);
    }
    if rt.wave2.paths.contains_key(&object) {
        return bezier_dispatch(rt, object, selector, args);
    }
    if rt.wave2.renderers.contains_key(&object) {
        return renderer_dispatch(rt, object, selector, args);
    }
    if rt.wave2.feedback.contains_key(&object) {
        return feedback_dispatch(rt, object, selector, args);
    }
    if rt.wave2.effects.contains_key(&object) {
        return effect_dispatch(rt, object, selector, args);
    }
    if rt.wave2.motion_effects.contains_key(&object) {
        return motion_dispatch(rt, object, selector, args);
    }
    if rt.wave2.activity_objects.contains_key(&object) {
        return activity_object_dispatch(rt, object, selector, args);
    }
    if rt.wave2.shortcut_items.contains_key(&object) {
        return shortcut_dispatch(rt, object, selector, args);
    }
    if rt.wave2.print_infos.contains_key(&object) {
        return print_info_dispatch(rt, object, selector, args);
    }
    if rt.wave2.print_formatters.contains_key(&object) {
        return formatter_dispatch(rt, object, selector, args);
    }
    if rt.wave2.accessibility_elements.contains_key(&object) {
        return accessibility_element_dispatch(rt, object, selector, args);
    }
    if rt.wave2.accessibility_actions.contains_key(&object) {
        return accessibility_action_dispatch(rt, object, selector, args);
    }
    if rt.wave2.appearance_proxies.contains_key(&object) {
        return appearance_proxy_dispatch(rt, object, selector, args);
    }
    if rt.wave2.touches.contains_key(&object) {
        return touch_dispatch(rt, object, selector, args);
    }
    if rt.wave2.events.contains_key(&object) {
        return event_dispatch(rt, object, selector, args);
    }
    if rt.print_interactions.contains_key(&PrintInteractionId(object as u32)) {
        return print_dispatch(rt, object, selector, args);
    }
    if rt.document_interactions.contains_key(&DocumentInteractionId(object as u32)) {
        rt.wave2
            .doc_interactions
            .entry(object)
            .or_insert_with(DocInteractionState::default);
        return doc_interaction_dispatch(rt, object, selector, args);
    }
    let view = ViewId(object as u32);
    if rt.visual_effect_views.contains_key(&view) {
        return visual_effect_view_dispatch(rt, view, selector, args);
    }
    // Renderer contexts and formats are aux objects without
    // dedicated state maps.
    if let Some(class) = rt.wave2.aux_class.get(&object).cloned() {
        if rt.class_inherits(&class, "UIGraphicsRendererContext") {
            return renderer_context_dispatch(rt, object, selector, args);
        }
        if rt.class_inherits(&class, "UIGraphicsRendererFormat") {
            return renderer_format_dispatch(rt, object, selector, args);
        }
        if rt.class_inherits(&class, "UIFocusSystem") {
            return Some(Ok(match selector {
                "focusedItem" => DispatchValue::Object(0),
                "requestFocusUpdateToEnvironment:" | "updateFocusIfNeeded" => DispatchValue::Void,
                _ => return None,
            }));
        }
        if rt.class_inherits(&class, "UIResponder") && !rt.views.contains_key(&view) {
            rt.wave2
                .responder_objects
                .entry(object)
                .or_insert_with(ResponderState::default);
            return responder_dispatch(rt, object, selector, args);
        }
    }
    if let Some(cid) = containers::ensure_controller(rt, object) {
        let class = rt
            .controllers
            .get(&cid)
            .map(|c| c.class_name.clone())
            .unwrap_or_default();
        if rt.class_inherits(&class, "UIReferenceLibraryViewController")
            || rt.class_inherits(&class, "UICloudSharingController")
            || rt.class_inherits(&class, "UIDocumentBrowserViewController")
        {
            return misc_controller_dispatch(rt, cid, selector, args);
        }
    }
    None
}


pub fn declared_methods(class_name: &str) -> Vec<(&'static str, &'static str)> {
    match class_name {
        "UIApplication" => vec![
            ("sharedApplication", "@@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("applicationState", "q@:"),
            ("applicationIconBadgeNumber", "q@:"),
            ("setApplicationIconBadgeNumber:", "v@:q"),
            ("keyWindow", "@@:"),
            ("windows", "@@:"),
            ("statusBarStyle", "q@:"),
            ("setStatusBarStyle:", "v@:q"),
            ("setStatusBarStyle:animated:", "v@:qB"),
            ("isStatusBarHidden", "B@:"),
            ("setStatusBarHidden:", "v@:B"),
            ("setStatusBarHidden:withAnimation:", "v@:Bq"),
            ("statusBarOrientation", "q@:"),
            ("statusBarFrame", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("isNetworkActivityIndicatorVisible", "B@:"),
            ("setNetworkActivityIndicatorVisible:", "v@:B"),
            ("isIdleTimerDisabled", "B@:"),
            ("setIdleTimerDisabled:", "v@:B"),
            ("openURL:", "B@:@"),
            ("openURL:options:completionHandler:", "v@:@@@"),
            ("canOpenURL:", "B@:@"),
            ("beginIgnoringInteractionEvents", "v@:"),
            ("endIgnoringInteractionEvents", "v@:"),
            ("isIgnoringInteractionEvents", "B@:"),
            ("beginBackgroundTaskWithName:expirationHandler:", "Q@:@ @"),
            ("beginBackgroundTaskWithExpirationHandler:", "Q@:@"),
            ("endBackgroundTask:", "v@:Q"),
            ("backgroundTimeRemaining", "d@:"),
            ("registerForRemoteNotifications", "v@:"),
            ("unregisterForRemoteNotifications", "v@:"),
            ("isRegisteredForRemoteNotifications", "B@:"),
            ("setMinimumBackgroundFetchInterval:", "v@:d"),
            ("shortcutItems", "@@:"),
            ("setShortcutItems:", "v@:@"),
            ("applicationSupportsShakeToEdit", "B@:"),
            ("setApplicationSupportsShakeToEdit:", "v@:B"),
            ("backgroundRefreshStatus", "q@:"),
            ("preferredContentSizeCategory", "@@:"),
            ("userInterfaceLayoutDirection", "q@:"),
            ("supportsMultipleScenes", "B@:"),
            ("connectedScenes", "@@:"),
            ("openSessions", "@@:"),
            ("requestSceneSessionActivation:userActivity:options:errorHandler:", "v@:@ @ @ @"),
            ("requestSceneSessionDestruction:options:errorHandler:", "v@:@ @ @"),
            ("sendEvent:", "v@:@"),
            ("sendAction:to:from:forEvent:", "B@:@ @ @ @"),
            ("targetForAction:withSender:", "@@::@"),
            ("currentUserNotificationSettings", "@@:"),
            ("scheduledLocalNotifications", "@@:"),
            ("cancelAllLocalNotifications", "v@:"),
            ("scheduleLocalNotification:", "v@:@"),
            ("cancelLocalNotification:", "v@:@"),
            ("presentLocalNotificationNow:", "v@:@"),
            ("registerUserNotificationSettings:", "v@:@"),
            ("endBackgroundTaskWithIdentifier:", "v@:Q"),
            ("currentEvent", "@@:"),
            ("exclusiveTouch", "B@:"),
            ("setExclusiveTouch:", "v@:B"),
        ],
        "UIDevice" => vec![
            ("currentDevice", "@@:"),
            ("name", "@@:"),
            ("systemName", "@@:"),
            ("systemVersion", "@@:"),
            ("model", "@@:"),
            ("localizedModel", "@@:"),
            ("userInterfaceIdiom", "q@:"),
            ("identifierForVendor", "@@:"),
            ("isMultitaskingSupported", "B@:"),
            ("isBatteryMonitoringEnabled", "B@:"),
            ("setBatteryMonitoringEnabled:", "v@:B"),
            ("batteryLevel", "f@:"),
            ("batteryState", "q@:"),
            ("isProximityMonitoringEnabled", "B@:"),
            ("setProximityMonitoringEnabled:", "v@:B"),
            ("proximityState", "B@:"),
            ("orientation", "q@:"),
            ("beginGeneratingDeviceOrientationNotifications", "v@:"),
            ("endGeneratingDeviceOrientationNotifications", "v@:"),
            ("isGeneratingDeviceOrientationNotifications", "B@:"),
            ("playInputClick", "v@:"),
        ],
        "UIScreen" => vec![
            ("mainScreen", "@@:"),
            ("screens", "@@:"),
            ("bounds", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("applicationFrame", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("scale", "d@:"),
            ("nativeScale", "d@:"),
            ("nativeBounds", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("brightness", "d@:"),
            ("setBrightness:", "v@:d"),
            ("isCaptured", "B@:"),
            ("wantsSoftwareDimming", "B@:"),
            ("setWantsSoftwareDimming:", "v@:B"),
            ("overscanCompensation", "q@:"),
            ("setOverscanCompensation:", "v@:q"),
            ("maximumFramesPerSecond", "q@:"),
            ("traitCollection", "@@:"),
            ("coordinateSpace", "@@:"),
            ("fixedCoordinateSpace", "@@:"),
            ("availableModes", "@@:"),
            ("preferredMode", "@@:"),
            ("currentMode", "@@:"),
            ("setCurrentMode:", "v@:@"),
            ("mirroredScreen", "@@:"),
            ("snapshotViewAfterScreenUpdates:", "@@:B"),
            ("focusSystem", "@@:"),
        ],
        "UITraitCollection" => vec![
            ("currentTraitCollection", "@@:"),
            ("systemTraitsAffectingColorAppearance", "@@:"),
            ("traitCollectionWithUserInterfaceStyle:", "@@:q"),
            ("traitCollectionWithHorizontalSizeClass:", "@@:q"),
            ("traitCollectionWithVerticalSizeClass:", "@@:q"),
            ("traitCollectionWithDisplayScale:", "@@:d"),
            ("traitCollectionWithUserInterfaceIdiom:", "@@:q"),
            ("traitCollectionWithLayoutDirection:", "@@:q"),
            ("traitCollectionWithPreferredContentSizeCategory:", "@@:@"),
            ("traitCollectionWithAccessibilityContrast:", "@@:q"),
            ("traitCollectionWithLegibilityWeight:", "@@:q"),
            ("traitCollectionWithUserInterfaceLevel:", "@@:q"),
            ("traitCollectionWithForceTouchCapability:", "@@:q"),
            ("traitCollectionWithDisplayGamut:", "@@:q"),
            ("traitCollectionWithTraitsFromCollections:", "@@:@"),
            ("initWithUserInterfaceStyle:", "@@:q"),
            ("initWithHorizontalSizeClass:", "@@:q"),
            ("initWithVerticalSizeClass:", "@@:q"),
            ("initWithDisplayScale:", "@@:d"),
            ("initWithUserInterfaceIdiom:", "@@:q"),
            ("initWithLayoutDirection:", "@@:q"),
            ("initWithPreferredContentSizeCategory:", "@@:@"),
            ("initWithAccessibilityContrast:", "@@:q"),
            ("initWithLegibilityWeight:", "@@:q"),
            ("initWithUserInterfaceLevel:", "@@:q"),
            ("initWithForceTouchCapability:", "@@:q"),
            ("initWithDisplayGamut:", "@@:q"),
            ("initWithTraitsFromCollections:", "@@:@"),
            ("userInterfaceStyle", "q@:"),
            ("horizontalSizeClass", "q@:"),
            ("verticalSizeClass", "q@:"),
            ("displayScale", "d@:"),
            ("userInterfaceIdiom", "q@:"),
            ("layoutDirection", "q@:"),
            ("preferredContentSizeCategory", "@@:"),
            ("accessibilityContrast", "q@:"),
            ("legibilityWeight", "q@:"),
            ("userInterfaceLevel", "q@:"),
            ("forceTouchCapability", "q@:"),
            ("displayGamut", "q@:"),
            ("containsTraitsInCollection:", "B@:@"),
            ("isEqual:", "B@:@"),
            ("traitCollectionByModifyingTraits:", "@@:@"),
            ("activeAppearance", "q@:"),
            ("imageConfiguration", "@@:"),
        ],
        "UIPasteboard" => vec![
            ("generalPasteboard", "@@:"),
            ("pasteboardWithName:create:", "@@:@B"),
            ("pasteboardWithUniqueName", "@@:"),
            ("removePasteboardWithName:", "v@:@"),
            ("name", "@@:"),
            ("isPersistent", "B@:"),
            ("setPersistent:", "v@:B"),
            ("changeCount", "q@:"),
            ("numberOfItems", "q@:"),
            ("string", "@@:"),
            ("setString:", "v@:@"),
            ("strings", "@@:"),
            ("setStrings:", "v@:@"),
            ("hasStrings", "B@:"),
            ("image", "@@:"),
            ("setImage:", "v@:@"),
            ("images", "@@:"),
            ("setImages:", "v@:@"),
            ("hasImages", "B@:"),
            ("URL", "@@:"),
            ("setURL:", "v@:@"),
            ("URLs", "@@:"),
            ("setURLs:", "v@:@"),
            ("hasURLs", "B@:"),
            ("color", "@@:"),
            ("setColor:", "v@:@"),
            ("colors", "@@:"),
            ("setColors:", "v@:@"),
            ("hasColors", "B@:"),
            ("dataForPasteboardType:", "@@:@"),
            ("setData:forPasteboardType:", "v@:@ @"),
            ("valueForPasteboardType:", "@@:@"),
            ("setValue:forPasteboardType:", "v@:@ @"),
            ("pasteboardTypes", "@@:"),
            ("pasteboardTypesForItemSet:", "@@:@"),
            ("containsPasteboardTypes:", "B@:@"),
            ("items", "@@:"),
            ("setItems:", "v@:@"),
            ("addItems:", "v@:@"),
        ],
        "UIGestureRecognizer" => vec![
            ("initWithTarget:action:", "@@:@ @"),
            ("addTarget:action:", "v@:@ @"),
            ("removeTarget:action:", "v@:@ @"),
            ("state", "q@:"),
            ("view", "@@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("isEnabled", "B@:"),
            ("setEnabled:", "v@:B"),
            ("cancelsTouchesInView", "B@:"),
            ("setCancelsTouchesInView:", "v@:B"),
            ("delaysTouchesBegan", "B@:"),
            ("setDelaysTouchesBegan:", "v@:B"),
            ("delaysTouchesEnded", "B@:"),
            ("setDelaysTouchesEnded:", "v@:B"),
            ("requiresExclusiveTouchType", "B@:"),
            ("setRequiresExclusiveTouchType:", "v@:B"),
            ("name", "@@:"),
            ("setName:", "v@:@"),
            ("locationInView:", "{CGPoint=dd}@:@"),
            ("locationOfTouch:inView:", "{CGPoint=dd}@:Q @"),
            ("numberOfTouches", "Q@:"),
            ("requireGestureRecognizerToFail:", "v@:@"),
            ("canPreventGestureRecognizer:", "B@:@"),
            ("canBePreventedByGestureRecognizer:", "B@:@"),
            ("shouldRequireFailureOfGestureRecognizer:", "B@:@"),
            ("shouldBeRequiredToFailByGestureRecognizer:", "B@:@"),
            ("reset", "v@:"),
            ("allowedTouchTypes", "@@:"),
            ("setAllowedTouchTypes:", "v@:@"),
            ("allowedPressTypes", "@@:"),
            ("setAllowedPressTypes:", "v@:@"),
        ],
        "UITapGestureRecognizer" => vec![
            ("numberOfTapsRequired", "Q@:"),
            ("setNumberOfTapsRequired:", "v@:Q"),
            ("numberOfTouchesRequired", "Q@:"),
            ("setNumberOfTouchesRequired:", "v@:Q"),
            ("buttonMask", "Q@:"),
            ("setButtonMask:", "v@:Q"),
        ],
        "UILongPressGestureRecognizer" => vec![
            ("minimumPressDuration", "d@:"),
            ("setMinimumPressDuration:", "v@:d"),
            ("numberOfTouchesRequired", "Q@:"),
            ("setNumberOfTouchesRequired:", "v@:Q"),
            ("numberOfTapsRequired", "Q@:"),
            ("setNumberOfTapsRequired:", "v@:Q"),
            ("allowableMovement", "d@:"),
            ("setAllowableMovement:", "v@:d"),
            ("buttonMask", "Q@:"),
            ("setButtonMask:", "v@:Q"),
        ],
        "UIPanGestureRecognizer" => vec![
            ("translationInView:", "{CGPoint=dd}@:@"),
            ("setTranslation:inView:", "v@:{CGPoint=dd}@"),
            ("velocityInView:", "{CGPoint=dd}@:@"),
            ("minimumNumberOfTouches", "Q@:"),
            ("setMinimumNumberOfTouches:", "v@:Q"),
            ("maximumNumberOfTouches", "Q@:"),
            ("setMaximumNumberOfTouches:", "v@:Q"),
            ("buttonMask", "Q@:"),
            ("setButtonMask:", "v@:Q"),
        ],
        "UISwipeGestureRecognizer" => vec![
            ("direction", "Q@:"),
            ("setDirection:", "v@:Q"),
            ("numberOfTouchesRequired", "Q@:"),
            ("setNumberOfTouchesRequired:", "v@:Q"),
        ],
        "UIPinchGestureRecognizer" => vec![
            ("scale", "d@:"),
            ("setScale:", "v@:d"),
            ("velocity", "d@:"),
        ],
        "UIRotationGestureRecognizer" => vec![
            ("rotation", "d@:"),
            ("setRotation:", "v@:d"),
            ("velocity", "d@:"),
        ],
        "UIScreenEdgePanGestureRecognizer" => vec![
            ("edges", "Q@:"),
            ("setEdges:", "v@:Q"),
            ("translationInView:", "{CGPoint=dd}@:@"),
            ("setTranslation:inView:", "v@:{CGPoint=dd}@"),
            ("velocityInView:", "{CGPoint=dd}@:@"),
        ],
        "UIHoverGestureRecognizer" => vec![
            ("buttonMask", "Q@:"),
            ("setButtonMask:", "v@:Q"),
        ],
        "UIMenuElement" => vec![
            ("title", "@@:"),
            ("setTitle:", "v@:@"),
            ("subtitle", "@@:"),
            ("setSubtitle:", "v@:@"),
            ("image", "@@:"),
            ("setImage:", "v@:@"),
            ("identifier", "@@:"),
            ("setIdentifier:", "v@:@"),
            ("attributes", "Q@:"),
            ("setAttributes:", "v@:Q"),
            ("state", "q@:"),
            ("setState:", "v@:q"),
        ],
        "UIMenu" => vec![
            ("menuWithTitle:children:", "@@:@ @"),
            ("menuWithTitle:image:identifier:options:children:", "@@:@ @ @ Q @"),
            ("menuWithChildren:", "@@:@"),
            ("initWithTitle:image:identifier:options:children:", "@@:@ @ @ Q @"),
            ("children", "@@:"),
            ("setChildren:", "v@:@"),
            ("options", "Q@:"),
            ("setOptions:", "v@:Q"),
            ("menuByReplacingChildren:", "@@:@"),
        ],
        "UIAction" => vec![
            ("actionWithTitle:image:identifier:handler:", "@@:@ @ @ @"),
            ("actionWithHandler:", "@@:@"),
            ("initWithTitle:image:identifier:handler:", "@@:@ @ @ @"),
            ("initWithHandler:", "@@:@"),
            ("handler", "@@:"),
            ("setHandler:", "v@:@"),
            ("performWithSender:target:", "v@:@ @"),
        ],
        "UICommand" => vec![
            ("commandWithTitle:image:action:propertyList:", "@@:@ @ : @"),
            ("commandWithTitle:action:", "@@:@ :"),
            ("initWithTitle:image:action:propertyList:", "@@:@ @ : @"),
            ("action", ":@:"),
            ("setAction:", "v@::"),
            ("input", "@@:"),
            ("setInput:", "v@:@"),
            ("modifierFlags", "q@:"),
            ("setModifierFlags:", "v@:q"),
            ("discoverabilityTitle", "@@:"),
            ("setDiscoverabilityTitle:", "v@:@"),
            ("alternates", "@@:"),
            ("wantsPriorityOverSystemBehavior", "B@:"),
            ("performWithSender:target:", "v@:@ @"),
        ],
        "UIKeyCommand" => vec![
            ("keyCommandWithInput:modifierFlags:action:", "@@:@ q :"),
            ("keyCommandWithTitle:input:modifierFlags:action:", "@@:@ @ q :"),
            ("initWithInput:modifierFlags:action:", "@@:@ q :"),
            ("initWithTitle:input:modifierFlags:action:", "@@:@ @ q :"),
            ("wantsPriorityOverSystemBehavior", "B@:"),
        ],
        "UIDeferredMenuElement" => vec![
            ("deferredMenuElementWithProvider:", "@@:@"),
            ("initWithElementProvider:", "@@:@"),
            ("elementProvider", "@@:"),
            ("setElementProvider:", "v@:@"),
        ],
        "UIContextMenuConfiguration" => vec![
            ("configurationWithIdentifier:previewProvider:actionProvider:", "@@:@ @ @"),
            ("initWithIdentifier:previewProvider:actionProvider:", "@@:@ @ @"),
            ("identifier", "@@:"),
            ("previewProvider", "@@:"),
            ("actionProvider", "@@:"),
        ],
        "UIScene" => vec![
            ("activationState", "q@:"),
            ("session", "@@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("title", "@@:"),
            ("setTitle:", "v@:@"),
            ("subtitle", "@@:"),
            ("setSubtitle:", "v@:@"),
        ],
        "UIWindowScene" => vec![
            ("windows", "@@:"),
            ("keyWindow", "@@:"),
            ("interfaceOrientation", "q@:"),
            ("traitCollection", "@@:"),
            ("screen", "@@:"),
            ("coordinateSpace", "@@:"),
            ("fixedCoordinateSpace", "@@:"),
            ("sizeRestrictions", "@@:"),
            ("windowingBehaviors", "@@:"),
            ("requestGeometryUpdateWithPreferences:errorHandler:", "v@:@ @"),
        ],
        "UISceneSession" => vec![
            ("role", "@@:"),
            ("persistentIdentifier", "@@:"),
            ("configuration", "@@:"),
            ("userInfo", "@@:"),
            ("setUserInfo:", "v@:@"),
            ("stateRestorationActivity", "@@:"),
            ("setStateRestorationActivity:", "v@:@"),
            ("scene", "@@:"),
        ],
        "NSLayoutConstraint" => vec![
            ("constraintWithItem:attribute:relatedBy:toItem:attribute:multiplier:constant:", "@@:@ q q @ q d d"),
            ("constraintsWithVisualFormat:options:metrics:views:", "@@:@ Q @ @"),
            ("activateConstraints:", "v@:@"),
            ("deactivateConstraints:", "v@:@"),
            ("initWithItem:attribute:relatedBy:toItem:attribute:multiplier:constant:", "@@:@ q q @ q d d"),
            ("firstItem", "@@:"),
            ("firstAttribute", "q@:"),
            ("secondItem", "@@:"),
            ("secondAttribute", "q@:"),
            ("relation", "q@:"),
            ("multiplier", "d@:"),
            ("constant", "d@:"),
            ("setConstant:", "v@:d"),
            ("priority", "f@:"),
            ("setPriority:", "v@:f"),
            ("isActive", "B@:"),
            ("setActive:", "v@:B"),
            ("identifier", "@@:"),
            ("setIdentifier:", "v@:@"),
            ("shouldBeArchived", "B@:"),
            ("setShouldBeArchived:", "v@:B"),
            ("firstAnchor", "@@:"),
            ("secondAnchor", "@@:"),
        ],
        "NSLayoutAnchor" | "NSLayoutXAxisAnchor" | "NSLayoutYAxisAnchor" | "NSLayoutDimension" => vec![
            ("constraintEqualToAnchor:", "@@:@"),
            ("constraintEqualToAnchor:constant:", "@@:@ d"),
            ("constraintEqualToAnchor:multiplier:", "@@:@ d"),
            ("constraintEqualToAnchor:multiplier:constant:", "@@:@ d d"),
            ("constraintGreaterThanOrEqualToAnchor:", "@@:@"),
            ("constraintGreaterThanOrEqualToAnchor:constant:", "@@:@ d"),
            ("constraintGreaterThanOrEqualToAnchor:multiplier:", "@@:@ d"),
            ("constraintGreaterThanOrEqualToAnchor:multiplier:constant:", "@@:@ d d"),
            ("constraintLessThanOrEqualToAnchor:", "@@:@"),
            ("constraintLessThanOrEqualToAnchor:constant:", "@@:@ d"),
            ("constraintLessThanOrEqualToAnchor:multiplier:", "@@:@ d"),
            ("constraintLessThanOrEqualToAnchor:multiplier:constant:", "@@:@ d d"),
            ("constraintEqualToConstant:", "@@:d"),
            ("constraintGreaterThanOrEqualToConstant:", "@@:d"),
            ("constraintLessThanOrEqualToConstant:", "@@:d"),
            ("anchorWithOffsetToAnchor:", "@@:@"),
        ],
        "UILayoutGuide" => vec![
            ("owningView", "@@:"),
            ("identifier", "@@:"),
            ("setIdentifier:", "v@:@"),
            ("layoutFrame", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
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
        ],
        "NSCollectionLayoutDimension" => vec![
            ("absoluteDimension:", "@@:d"),
            ("fractionalWidthDimension:", "@@:d"),
            ("fractionalHeightDimension:", "@@:d"),
            ("estimatedDimension:", "@@:d"),
            ("dimension", "d@:"),
            ("isAbsolute", "B@:"),
            ("isEstimated", "B@:"),
            ("isFractionalWidth", "B@:"),
            ("isFractionalHeight", "B@:"),
        ],
        "NSCollectionLayoutSize" => vec![
            ("sizeWithWidthDimension:heightDimension:", "@@:@ @"),
            ("widthDimension", "@@:"),
            ("heightDimension", "@@:"),
        ],
        "NSCollectionLayoutItem" => vec![
            ("itemWithLayoutSize:", "@@:@"),
            ("itemWithLayoutSize:supplementaryItems:", "@@:@ @"),
            ("layoutSize", "@@:"),
            ("contentInsets", "{NSDirectionalEdgeInsets=dddd}@:"),
            ("setContentInsets:", "v@:{NSDirectionalEdgeInsets=dddd}"),
            ("supplementaryItems", "@@:"),
            ("setSupplementaryItems:", "v@:@"),
            ("edgeSpacing", "@@:"),
            ("setEdgeSpacing:", "v@:@"),
        ],
        "NSCollectionLayoutGroup" => vec![
            ("horizontalGroupWithLayoutSize:subitems:", "@@:@ @"),
            ("verticalGroupWithLayoutSize:subitems:", "@@:@ @"),
            ("horizontalGroupWithLayoutSize:repeatingSubitem:count:", "@@:@ @ q"),
            ("verticalGroupWithLayoutSize:repeatingSubitem:count:", "@@:@ @ q"),
            ("layoutSize", "@@:"),
            ("subitems", "@@:"),
            ("contentInsets", "{NSDirectionalEdgeInsets=dddd}@:"),
            ("setContentInsets:", "v@:{NSDirectionalEdgeInsets=dddd}"),
            ("interItemSpacing", "@@:"),
            ("setInterItemSpacing:", "v@:@"),
            ("edgeSpacing", "@@:"),
            ("setEdgeSpacing:", "v@:@"),
        ],
        "NSCollectionLayoutSection" => vec![
            ("sectionWithGroup:", "@@:@"),
            ("group", "@@:"),
            ("contentInsets", "{NSDirectionalEdgeInsets=dddd}@:"),
            ("setContentInsets:", "v@:{NSDirectionalEdgeInsets=dddd}"),
            ("interGroupSpacing", "d@:"),
            ("setInterGroupSpacing:", "v@:d"),
            ("orthogonalScrollingBehavior", "q@:"),
            ("setOrthogonalScrollingBehavior:", "v@:q"),
            ("boundarySupplementaryItems", "@@:"),
            ("setBoundarySupplementaryItems:", "v@:@"),
            ("decorationItems", "@@:"),
            ("setDecorationItems:", "v@:@"),
            ("visibleItemsInvalidationHandler", "@@:"),
            ("setVisibleItemsInvalidationHandler:", "v@:@"),
        ],
        "NSCollectionLayoutSupplementaryItem" => vec![
            ("supplementaryItemWithLayoutSize:elementKind:containerAnchor:", "@@:@ @ @"),
            ("supplementaryItemWithLayoutSize:elementKind:itemAnchor:", "@@:@ @ @"),
            ("layoutSize", "@@:"),
            ("elementKind", "@@:"),
            ("alignment", "Q@:"),
            ("absoluteOffset", "{CGPoint=dd}@:"),
            ("setAbsoluteOffset:", "v@:{CGPoint=dd}"),
            ("pinToVisibleBounds", "B@:"),
            ("setPinToVisibleBounds:", "v@:B"),
            ("zIndex", "q@:"),
            ("setZIndex:", "v@:q"),
        ],
        "NSCollectionLayoutAnchor" => vec![
            ("layoutAnchorWithEdges:", "@@:Q"),
            ("layoutAnchorWithEdges:absoluteOffset:", "@@:Q {CGPoint=dd}"),
            ("layoutAnchorWithEdges:fractionalOffset:", "@@:Q {CGPoint=dd}"),
            ("edges", "Q@:"),
            ("offset", "{CGPoint=dd}@:"),
        ],
        "NSCollectionLayoutSpacing" => vec![
            ("fixedSpacing:", "@@:d"),
            ("flexibleSpacing:", "@@:d"),
            ("fixedSpacing", "d@:"),
            ("flexibleSpacing", "d@:"),
        ],
        "NSCollectionLayoutEdgeSpacing" => vec![
            ("edgeSpacingForLeading:top:trailing:bottom:", "@@:@ @ @ @"),
            ("leading", "@@:"),
            ("top", "@@:"),
            ("trailing", "@@:"),
            ("bottom", "@@:"),
        ],
        "UIBezierPath" => vec![
            ("bezierPath", "@@:"),
            ("bezierPathWithRect:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("bezierPathWithOvalInRect:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("bezierPathWithRoundedRect:cornerRadius:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}d"),
            ("bezierPathWithRoundedRect:byRoundingCorners:cornerRadii:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}Q{CGSize=dd}"),
            ("bezierPathWithArcCenter:radius:startAngle:endAngle:clockwise:", "@@:{CGPoint=dd}dd d B"),
            ("bezierPathWithCGPath:", "@@:^{CGPath=}"),
            ("initWithRect:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("initWithOvalInRect:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("initWithRoundedRect:cornerRadius:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}d"),
            ("initWithRoundedRect:byRoundingCorners:cornerRadii:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}Q{CGSize=dd}"),
            ("initWithArcCenter:radius:startAngle:endAngle:clockwise:", "@@:{CGPoint=dd}dd d B"),
            ("initWithCGPath:", "@@:^{CGPath=}"),
            ("moveToPoint:", "v@:{CGPoint=dd}"),
            ("addLineToPoint:", "v@:{CGPoint=dd}"),
            ("addCurveToPoint:controlPoint1:controlPoint2:", "v@:{CGPoint=dd}{CGPoint=dd}{CGPoint=dd}"),
            ("addQuadCurveToPoint:controlPoint:", "v@:{CGPoint=dd}{CGPoint=dd}"),
            ("addArcWithCenter:radius:startAngle:endAngle:clockwise:", "v@:{CGPoint=dd}dd d B"),
            ("closePath", "v@:"),
            ("removeAllPoints", "v@:"),
            ("appendPath:", "v@:@"),
            ("applyTransform:", "v@:{CGAffineTransform=dddddd}"),
            ("isEmpty", "B@:"),
            ("bounds", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("currentPoint", "{CGPoint=dd}@:"),
            ("containsPoint:", "B@:{CGPoint=dd}"),
            ("lineWidth", "d@:"),
            ("setLineWidth:", "v@:d"),
            ("lineCapStyle", "q@:"),
            ("setLineCapStyle:", "v@:q"),
            ("lineJoinStyle", "q@:"),
            ("setLineJoinStyle:", "v@:q"),
            ("miterLimit", "d@:"),
            ("setMiterLimit:", "v@:d"),
            ("flatness", "d@:"),
            ("setFlatness:", "v@:d"),
            ("usesEvenOddFillRule", "B@:"),
            ("setUsesEvenOddFillRule:", "v@:B"),
            ("setLineDash:count:phase:", "v@:r^dq d"),
            ("fill", "v@:"),
            ("fillWithBlendMode:alpha:", "v@:q d"),
            ("stroke", "v@:"),
            ("strokeWithBlendMode:alpha:", "v@:q d"),
            ("addClip", "v@:"),
            ("CGPath", "^{CGPath=}@:"),
            ("bezierPathByReversingPath", "@@:"),
        ],
        "UIBlurEffect" => vec![
            ("effectWithStyle:", "@@:q"),
            ("style", "q@:"),
        ],
        "UIVibrancyEffect" => vec![
            ("effectForBlurEffect:", "@@:@"),
            ("effectForBlurEffect:style:", "@@:@ q"),
            ("initWithBlurEffect:", "@@:@"),
            ("blurEffect", "@@:"),
        ],
        "UIGlassEffect" => vec![
            ("effectWithStyle:", "@@:q"),
            ("tintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("isInteractive", "B@:"),
            ("setInteractive:", "v@:B"),
        ],
        "UIVisualEffectView" => vec![
            ("initWithEffect:", "@@:@"),
            ("effect", "@@:"),
            ("setEffect:", "v@:@"),
            ("contentView", "@@:"),
        ],
        "UIFeedbackGenerator" => vec![
            ("prepare", "v@:"),
        ],
        "UIImpactFeedbackGenerator" => vec![
            ("initWithStyle:", "@@:q"),
            ("impactOccurred", "v@:"),
            ("impactOccurredWithIntensity:", "v@:d"),
            ("impactOccurredIntensity:", "v@:d"),
        ],
        "UISelectionFeedbackGenerator" => vec![
            ("selectionChanged", "v@:"),
        ],
        "UINotificationFeedbackGenerator" => vec![
            ("notificationOccurred:", "v@:q"),
        ],
        "UIMotionEffect" => vec![
            ("keyPathsAndRelativeValuesForViewerOffset:", "@@:{UIOffset=dd}"),
        ],
        "UIInterpolatingMotionEffect" => vec![
            ("initWithKeyPath:type:minimumRelativeValue:maximumRelativeValue:", "@@:@ q @ @"),
            ("keyPath", "@@:"),
            ("setKeyPath:", "v@:@"),
            ("type", "q@:"),
            ("setType:", "v@:q"),
            ("minimumRelativeValue", "@@:"),
            ("setMinimumRelativeValue:", "v@:@"),
            ("maximumRelativeValue", "@@:"),
            ("setMaximumRelativeValue:", "v@:@"),
        ],
        "UIMotionEffectGroup" => vec![
            ("initWithMotionEffects:", "@@:@"),
            ("motionEffects", "@@:"),
            ("setMotionEffects:", "v@:@"),
        ],
        "UIViewPropertyAnimator" => vec![
            ("runningPropertyAnimatorWithDuration:delay:options:animations:completion:", "@@:d d Q @ @"),
            ("propertyAnimatorWithDuration:curve:animations:", "@@:d q @"),
            ("initWithDuration:curve:animations:", "@@:d q @"),
            ("initWithDuration:timingParameters:", "@@:d @"),
            ("initWithDuration:controlPoint1:controlPoint2:animations:", "@@:d {CGPoint=dd} {CGPoint=dd} @"),
            ("initWithDuration:dampingRatio:animations:", "@@:d d @"),
            ("addAnimations:", "v@:@"),
            ("addAnimations:delayFactor:", "v@:@ d"),
            ("addCompletion:", "v@:@"),
            ("startAnimation", "v@:"),
            ("startAnimationAfterDelay:", "v@:d"),
            ("pauseAnimation", "v@:"),
            ("stopAnimation:", "v@:B"),
            ("finishAnimationAtPosition:", "v@:q"),
            ("continueAnimationWithTimingParameters:durationFactor:", "v@:@ d"),
            ("duration", "d@:"),
            ("delay", "d@:"),
            ("setDelay:", "v@:d"),
            ("state", "q@:"),
            ("isRunning", "B@:"),
            ("fractionComplete", "d@:"),
            ("setFractionComplete:", "v@:d"),
            ("isReversed", "B@:"),
            ("setReversed:", "v@:B"),
            ("scrubsLinearly", "B@:"),
            ("setScrubsLinearly:", "v@:B"),
            ("isUserInteractionEnabled", "B@:"),
            ("setUserInteractionEnabled:", "v@:B"),
            ("pausesOnCompletion", "B@:"),
            ("setPausesOnCompletion:", "v@:B"),
        ],
        "UIGraphicsRenderer" => vec![
            ("format", "@@:"),
        ],
        "UIGraphicsImageRenderer" => vec![
            ("initWithSize:", "@@:{CGSize=dd}"),
            ("initWithSize:format:", "@@:{CGSize=dd}@"),
            ("imageWithActions:", "@@:@"),
            ("pngDataWithActions:", "@@:@"),
            ("jpegDataWithCompressionQuality:actions:", "@@:d @"),
            ("runDrawingActions:", "v@:@"),
        ],
        "UIGraphicsPDFRenderer" => vec![
            ("initWithBounds:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("initWithBounds:format:", "@@:{CGRect={CGPoint=dd}{CGSize=dd}}@"),
            ("pdfDataWithActions:", "@@:@"),
            ("writePDFToURL:withActions:", "B@:@ @"),
            ("writePDFToFile:withActions:", "B@:@ @"),
        ],
        "UIGraphicsRendererContext" => vec![
            ("cgContext", "^{CGContext=}@:"),
            ("format", "@@:"),
        ],
        "UIGraphicsImageRendererContext" => vec![
            ("currentImage", "@@:"),
        ],
        "UIGraphicsPDFRendererContext" => vec![
            ("pdfContextBounds", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("beginPage", "v@:"),
            ("beginPageWithBounds:pageInfo:", "v@:{CGRect={CGPoint=dd}{CGSize=dd}}@"),
            ("setURL:forRect:", "v@:@ {CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("addDestinationNamed:atPoint:", "v@:@ {CGPoint=dd}"),
        ],
        "UIGraphicsImageRendererFormat" => vec![
            ("defaultFormat", "@@:"),
            ("formatForTraitCollection:", "@@:@"),
            ("scale", "d@:"),
            ("setScale:", "v@:d"),
            ("opaque", "B@:"),
            ("setOpaque:", "v@:B"),
            ("preferredRange", "q@:"),
            ("setPreferredRange:", "v@:q"),
            ("bounds", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
        ],
        "UIGraphicsPDFRendererFormat" => vec![
            ("defaultFormat", "@@:"),
            ("formatForTraitCollection:", "@@:@"),
            ("documentInfo", "@@:"),
            ("setDocumentInfo:", "v@:@"),
        ],
        "UIPrintInteractionController" => vec![
            ("sharedPrintController", "@@:"),
            ("isPrintingAvailable", "B@:"),
            ("printInfo", "@@:"),
            ("setPrintInfo:", "v@:@"),
            ("printingItem", "@@:"),
            ("setPrintingItem:", "v@:@"),
            ("printingItems", "@@:"),
            ("setPrintingItems:", "v@:@"),
            ("printFormatter", "@@:"),
            ("setPrintFormatter:", "v@:@"),
            ("printPageRenderer", "@@:"),
            ("setPrintPageRenderer:", "v@:@"),
            ("showsPageRange", "B@:"),
            ("setShowsPageRange:", "v@:B"),
            ("showsNumberOfCopies", "B@:"),
            ("setShowsNumberOfCopies:", "v@:B"),
            ("showsPaperSelectionForLoadedPapers", "B@:"),
            ("setShowsPaperSelectionForLoadedPapers:", "v@:B"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("presentAnimated:completionHandler:", "B@:B @"),
            ("presentFromRect:inView:animated:completionHandler:", "B@:{CGRect={CGPoint=dd}{CGSize=dd}}@ B @"),
            ("presentFromBarButtonItem:animated:completionHandler:", "B@:@ B @"),
            ("dismissAnimated:", "v@:B"),
        ],
        "UIPrintInfo" => vec![
            ("printInfo", "@@:"),
            ("jobName", "@@:"),
            ("setJobName:", "v@:@"),
            ("outputType", "q@:"),
            ("setOutputType:", "v@:q"),
            ("orientation", "q@:"),
            ("setOrientation:", "v@:q"),
            ("duplex", "q@:"),
            ("setDuplex:", "v@:q"),
            ("printerID", "@@:"),
            ("setPrinterID:", "v@:@"),
        ],
        "UIPrintFormatter" => vec![
            ("contentInsets", "{UIEdgeInsets=dddd}@:"),
            ("setContentInsets:", "v@:{UIEdgeInsets=dddd}"),
            ("maximumContentWidth", "d@:"),
            ("setMaximumContentWidth:", "v@:d"),
            ("maximumContentHeight", "d@:"),
            ("setMaximumContentHeight:", "v@:d"),
            ("startPage", "q@:"),
            ("setStartPage:", "v@:q"),
            ("perPageContentInsets", "{UIEdgeInsets=dddd}@:"),
            ("setPerPageContentInsets:", "v@:{UIEdgeInsets=dddd}"),
            ("pageCount", "q@:"),
            ("rectForPageAtIndex:", "{CGRect={CGPoint=dd}{CGSize=dd}}@:q"),
            ("drawInRect:forPageAtIndex:", "v@:{CGRect={CGPoint=dd}{CGSize=dd}}q"),
        ],
        "UISimpleTextPrintFormatter" => vec![
            ("initWithText:", "@@:@"),
            ("text", "@@:"),
            ("setText:", "v@:@"),
            ("font", "@@:"),
            ("setFont:", "v@:@"),
            ("color", "@@:"),
            ("setColor:", "v@:@"),
            ("textAlignment", "q@:"),
            ("setTextAlignment:", "v@:q"),
        ],
        "UIMarkupTextPrintFormatter" => vec![
            ("initWithMarkupText:", "@@:@"),
            ("markupText", "@@:"),
            ("setMarkupText:", "v@:@"),
        ],
        "UIViewPrintFormatter" => vec![
            ("initWithView:", "@@:@"),
            ("view", "@@:"),
        ],
        "UIDocumentInteractionController" => vec![
            ("interactionControllerWithURL:", "@@:@"),
            ("initWithURL:", "@@:@"),
            ("URL", "@@:"),
            ("setURL:", "v@:@"),
            ("name", "@@:"),
            ("setName:", "v@:@"),
            ("UTI", "@@:"),
            ("setUTI:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("annotation", "@@:"),
            ("setAnnotation:", "v@:@"),
            ("presentPreviewAnimated:", "B@:B"),
            ("presentOpenInMenuFromRect:inView:animated:", "B@:{CGRect={CGPoint=dd}{CGSize=dd}}@ B"),
            ("presentOptionsMenuFromRect:inView:animated:", "B@:{CGRect={CGPoint=dd}{CGSize=dd}}@ B"),
            ("dismissPreviewAnimated:", "v@:B"),
            ("dismissMenuAnimated:", "v@:B"),
            ("icons", "@@:"),
            ("gestureRecognizers", "@@:"),
        ],
        "UIReferenceLibraryViewController" => vec![
            ("initWithTerm:", "@@:@"),
            ("term", "@@:"),
            ("dictionaryHasDefinitionForTerm:", "B@:@"),
        ],
        "UICloudSharingController" => vec![
            ("initWithPreparationHandler:", "@@:@"),
            ("available", "B@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
        ],
        "UIDocumentBrowserViewController" => vec![
            ("initForOpeningContentTypes:", "@@:@"),
            ("allowsDocumentCreation", "B@:"),
            ("setAllowsDocumentCreation:", "v@:B"),
            ("allowsPickingMultipleItems", "B@:"),
            ("setAllowsPickingMultipleItems:", "v@:B"),
            ("browserUserInterfaceStyle", "q@:"),
            ("setBrowserUserInterfaceStyle:", "v@:q"),
            ("shouldShowFileExtensions", "B@:"),
            ("setShouldShowFileExtensions:", "v@:B"),
            ("directoryURL", "@@:"),
            ("setDirectoryURL:", "v@:@"),
            ("additionalLeadingNavigationBarButtonItems", "@@:"),
            ("setAdditionalLeadingNavigationBarButtonItems:", "v@:@"),
            ("additionalTrailingNavigationBarButtonItems", "@@:"),
            ("setAdditionalTrailingNavigationBarButtonItems:", "v@:@"),
            ("customActions", "@@:"),
            ("setCustomActions:", "v@:@"),
        ],
        "UIActivity" => vec![
            ("activityType", "@@:"),
            ("activityTitle", "@@:"),
            ("activityImage", "@@:"),
            ("activityCategory", "q@:"),
            ("canPerformWithActivityItems:", "B@:@"),
            ("prepareWithActivityItems:", "v@:@"),
            ("performActivity", "v@:"),
            ("activityDidFinish:", "v@:B"),
            ("activityViewController", "@@:"),
        ],
        "UIApplicationShortcutItem" => vec![
            ("initWithType:localizedTitle:localizedSubtitle:icon:userInfo:", "@@:@ @ @ @ @"),
            ("type", "@@:"),
            ("localizedTitle", "@@:"),
            ("localizedSubtitle", "@@:"),
            ("icon", "@@:"),
            ("userInfo", "@@:"),
        ],
        "UIEvent" => vec![
            ("type", "q@:"),
            ("subtype", "q@:"),
            ("timestamp", "d@:"),
            ("allTouches", "@@:"),
            ("touchesForView:", "@@:@"),
            ("touchesForWindow:", "@@:@"),
            ("touchesForGestureRecognizer:", "@@:@"),
            ("allPresses", "@@:"),
            ("pressesForGestureRecognizer:", "@@:@"),
            ("buttonMask", "Q@:"),
            ("modifierFlags", "q@:"),
        ],
        "UITouch" => vec![
            ("phase", "q@:"),
            ("tapCount", "Q@:"),
            ("timestamp", "d@:"),
            ("view", "@@:"),
            ("window", "@@:"),
            ("gestureRecognizers", "@@:"),
            ("type", "q@:"),
            ("majorRadius", "d@:"),
            ("locationInView:", "{CGPoint=dd}@:@"),
            ("previousLocationInView:", "{CGPoint=dd}@:@"),
            ("preciseLocationInView:", "{CGPoint=dd}@:@"),
            ("precisePreviousLocationInView:", "{CGPoint=dd}@:@"),
            ("azimuthAngleInView:", "d@:@"),
            ("azimuthUnitVectorInView:", "{CGVector=dd}@:@"),
            ("altitudeAngle", "d@:"),
            ("estimatedProperties", "Q@:"),
            ("force", "d@:"),
            ("maximumPossibleForce", "d@:"),
        ],
        "UIPress" => vec![
            ("phase", "q@:"),
            ("timestamp", "d@:"),
            ("view", "@@:"),
            ("window", "@@:"),
            ("locationInView:", "{CGPoint=dd}@:@"),
            ("key", "@@:"),
            ("type", "q@:"),
            ("force", "d@:"),
        ],
        "UIFocusSystem" => vec![
            ("focusSystemForEnvironment:", "@@:@"),
            ("focusedItem", "@@:"),
            ("requestFocusUpdateToEnvironment:", "v@:@"),
            ("updateFocusIfNeeded", "v@:"),
        ],
        "UIAccessibilityElement" => vec![
            ("initWithAccessibilityContainer:", "@@:@"),
            ("accessibilityContainer", "@@:"),
            ("setAccessibilityContainer:", "v@:@"),
            ("accessibilityFrame", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("setAccessibilityFrame:", "v@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("accessibilityLabel", "@@:"),
            ("setAccessibilityLabel:", "v@:@"),
            ("accessibilityValue", "@@:"),
            ("setAccessibilityValue:", "v@:@"),
            ("accessibilityTraits", "Q@:"),
            ("setAccessibilityTraits:", "v@:Q"),
            ("accessibilityHint", "@@:"),
            ("setAccessibilityHint:", "v@:@"),
            ("accessibilityIdentifier", "@@:"),
            ("setAccessibilityIdentifier:", "v@:@"),
            ("accessibilityLanguage", "@@:"),
            ("setAccessibilityLanguage:", "v@:@"),
            ("accessibilityCustomActions", "@@:"),
            ("setAccessibilityCustomActions:", "v@:@"),
            ("accessibilityActivate", "B@:"),
            ("accessibilityIncrement", "v@:"),
            ("accessibilityDecrement", "v@:"),
            ("accessibilityScroll:", "B@:q"),
            ("accessibilityPerformEscape", "B@:"),
            ("accessibilityPerformMagicTap", "B@:"),
            ("accessibilityElementDidBecomeFocused", "v@:"),
            ("accessibilityElementDidLoseFocus", "v@:"),
            ("isAccessibilityElement", "B@:"),
            ("setIsAccessibilityElement:", "v@:B"),
            ("accessibilityElementsHidden", "B@:"),
            ("setAccessibilityElementsHidden:", "v@:B"),
            ("shouldGroupAccessibilityChildren", "B@:"),
            ("setShouldGroupAccessibilityChildren:", "v@:B"),
            ("accessibilityNavigationStyle", "q@:"),
            ("setAccessibilityNavigationStyle:", "v@:q"),
            ("accessibilityActivationPoint", "{CGPoint=dd}@:"),
            ("setAccessibilityActivationPoint:", "v@:{CGPoint=dd}"),
            ("accessibilityPath", "@@:"),
            ("setAccessibilityPath:", "v@:@"),
        ],
        "UIAccessibilityCustomAction" => vec![
            ("initWithName:target:selector:", "@@:@ @ :"),
            ("initWithName:actionHandler:", "@@:@ @"),
            ("name", "@@:"),
            ("setName:", "v@:@"),
            ("target", "@@:"),
            ("setTarget:", "v@:@"),
            ("selector", ":@:"),
            ("setSelector:", "v@::"),
            ("actionHandler", "@@:"),
            ("setActionHandler:", "v@:@"),
        ],
        _ => Vec::new(),
    }
}

