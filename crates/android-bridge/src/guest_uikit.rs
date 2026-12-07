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
    // Slice 2: containers.
    pub const DRAIN_PENDING: u32 = 307;
    pub const NAV_PUSH: u32 = 308;
    pub const NAV_POP: u32 = 309;
    pub const NAV_POP_TO: u32 = 310;
    pub const NAV_POP_TO_ROOT: u32 = 311;
    pub const NAV_SET_STACK: u32 = 312;
    pub const NAV_SET_BAR_HIDDEN: u32 = 313;
    pub const NAV_SET_TOOLBAR_HIDDEN: u32 = 314;
    pub const NAV_LINK_BAR: u32 = 315;
    pub const TAB_SET_CONTROLLERS: u32 = 316;
    pub const TAB_SELECT: u32 = 317;
    pub const TAB_LINK_BAR: u32 = 318;
    pub const VC_SET_TITLE: u32 = 319;
    pub const VC_SET_TAB_ITEM: u32 = 320;
    pub const VC_SET_TAB_ITEM_IMAGE: u32 = 321;
    pub const NAVITEM_SET_TITLE: u32 = 322;
    pub const NAVITEM_SET_BACK_TITLE: u32 = 323;
    pub const NAVITEM_SET_HIDES_BACK: u32 = 324;
    pub const NAVITEM_SET_BAR_ITEM: u32 = 325;
    pub const NAVITEM_SET_BAR_ITEM_IMAGE: u32 = 326;
    pub const NAVITEM_CLEAR_BAR_ITEM: u32 = 327;
    pub const TABLE_CELL_REGISTER: u32 = 328;
    pub const TABLE_CELL_UNREGISTER: u32 = 329;
    pub const COLLECTION_CELL_REGISTER: u32 = 330;
    pub const COLLECTION_CELL_UNREGISTER: u32 = 331;
    pub const SCROLL_SET_CONTENT_SIZE: u32 = 332;
    pub const SCROLL_SET_CONTENT_OFFSET: u32 = 333;
    pub const VIEW_SYNC_FRAME: u32 = 334;
    pub const BAR_SET_BAR_TINT: u32 = 335;
    pub const STRING_DRAW: u32 = 336;
    pub const STRING_SIZE: u32 = 337;
    pub const CONTROL_SET_STATE: u32 = 338;
    pub const SWITCH_SET_ON: u32 = 339;
    pub const SWITCH_SET_TINT: u32 = 340;
    pub const SWITCH_SET_IMAGE: u32 = 341;
    pub const SWITCH_SET_STYLE: u32 = 342;
    pub const SLIDER_SET_VALUE: u32 = 343;
    pub const SLIDER_SET_RANGE: u32 = 344;
    pub const SLIDER_SET_CONTINUOUS: u32 = 345;
    pub const SLIDER_SET_TINT: u32 = 346;
    pub const SLIDER_SET_IMAGE: u32 = 347;
    pub const STEPPER_SET_VALUE: u32 = 348;
    pub const STEPPER_SET_PROPS: u32 = 349;
    pub const STEPPER_SET_IMAGE: u32 = 350;
    pub const SEGMENTED_SET_COUNT: u32 = 351;
    pub const SEGMENTED_SET_TITLE: u32 = 352;
    pub const SEGMENTED_SET_IMAGE: u32 = 353;
    pub const SEGMENTED_SET_WIDTH: u32 = 354;
    pub const SEGMENTED_SET_ENABLED: u32 = 355;
    pub const SEGMENTED_SET_SELECTED: u32 = 356;
    pub const SEGMENTED_SET_PROPS: u32 = 357;
    pub const SEGMENTED_SET_TINT: u32 = 358;
    pub const PROGRESS_SET: u32 = 359;
    pub const PROGRESS_SET_STYLE: u32 = 360;
    pub const PROGRESS_SET_TINT: u32 = 361;
    pub const PROGRESS_SET_IMAGE: u32 = 362;
    pub const INDICATOR_SET: u32 = 363;
    pub const INDICATOR_SET_COLOR: u32 = 364;
    pub const TEXTFIELD_SET_TEXT: u32 = 365;
    pub const TEXTFIELD_SET_PLACEHOLDER: u32 = 366;
    pub const TEXTFIELD_SET_FONT: u32 = 367;
    pub const TEXTFIELD_SET_TEXT_COLOR: u32 = 368;
    pub const TEXTFIELD_SET_PROPS_A: u32 = 369;
    pub const TEXTFIELD_SET_PROPS_B: u32 = 370;
    pub const TEXTFIELD_SET_SIDE_VIEW: u32 = 371;
    pub const TEXTVIEW_SET_TEXT: u32 = 372;
    pub const TEXTVIEW_SET_FONT: u32 = 373;
    pub const TEXTVIEW_SET_TEXT_COLOR: u32 = 374;
    pub const TEXTVIEW_SET_PROPS: u32 = 375;
    pub const TEXTVIEW_SET_KEYBOARD_PROPS: u32 = 376;
    pub const TEXT_SET_DELEGATE: u32 = 377;
    pub const TEXT_SET_SELECTED_RANGE: u32 = 378;
    pub const TEXT_BECOME_FIRST_RESPONDER: u32 = 379;
    pub const TEXT_RESIGN_FIRST_RESPONDER: u32 = 380;
    pub const STACK_SET_PROPS: u32 = 381;
    pub const STACK_ADD_ARRANGED: u32 = 382;
    pub const STACK_REMOVE_ARRANGED: u32 = 383;
    pub const STACK_SET_CUSTOM_SPACING: u32 = 384;
    pub const SCROLL_SET_DELEGATE: u32 = 385;
    pub const SCROLL_SET_PROPS_A: u32 = 386;
    pub const SCROLL_SET_PROPS_B: u32 = 387;
    pub const SCROLL_SET_INSET: u32 = 388;
    pub const SCROLL_SET_ZOOM: u32 = 389;
    pub const SCROLL_SET_ZOOM_RANGE: u32 = 390;
    pub const SCROLL_SET_REFRESH: u32 = 391;
    pub const PICKER_SET_REFS: u32 = 392;
    pub const PICKER_SET_COMPONENT: u32 = 393;
    pub const PICKER_SET_SELECTED: u32 = 394;
    pub const PICKER_SET_SHOWS: u32 = 395;
    // Slice 4: gestures + text depth ride one multiplexed
    // index (256, the free slot in the host table; the
    // stub table caps at 1024 and 396..=1019 are taken by
    // the libSystem and QuartzCore tables).
    pub const GESTURE_BRIDGE: u32 = 256;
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
        "_IOSGuestDrainPending" => guest_fn::DRAIN_PENDING,
        "_IOSGuestNavPush" => guest_fn::NAV_PUSH,
        "_IOSGuestNavPop" => guest_fn::NAV_POP,
        "_IOSGuestNavPopTo" => guest_fn::NAV_POP_TO,
        "_IOSGuestNavPopToRoot" => guest_fn::NAV_POP_TO_ROOT,
        "_IOSGuestNavSetStack" => guest_fn::NAV_SET_STACK,
        "_IOSGuestNavSetBarHidden" => guest_fn::NAV_SET_BAR_HIDDEN,
        "_IOSGuestNavSetToolbarHidden" => guest_fn::NAV_SET_TOOLBAR_HIDDEN,
        "_IOSGuestNavLinkBar" => guest_fn::NAV_LINK_BAR,
        "_IOSGuestTabSetControllers" => guest_fn::TAB_SET_CONTROLLERS,
        "_IOSGuestTabSelect" => guest_fn::TAB_SELECT,
        "_IOSGuestTabLinkBar" => guest_fn::TAB_LINK_BAR,
        "_IOSGuestViewControllerSetTitle" => guest_fn::VC_SET_TITLE,
        "_IOSGuestViewControllerSetTabItem" => guest_fn::VC_SET_TAB_ITEM,
        "_IOSGuestViewControllerSetTabItemImage" => guest_fn::VC_SET_TAB_ITEM_IMAGE,
        "_IOSGuestNavItemSetTitle" => guest_fn::NAVITEM_SET_TITLE,
        "_IOSGuestNavItemSetBackTitle" => guest_fn::NAVITEM_SET_BACK_TITLE,
        "_IOSGuestNavItemSetHidesBack" => guest_fn::NAVITEM_SET_HIDES_BACK,
        "_IOSGuestNavItemSetBarItem" => guest_fn::NAVITEM_SET_BAR_ITEM,
        "_IOSGuestNavItemSetBarItemImage" => guest_fn::NAVITEM_SET_BAR_ITEM_IMAGE,
        "_IOSGuestNavItemClearBarItem" => guest_fn::NAVITEM_CLEAR_BAR_ITEM,
        "_IOSGuestTableCellRegister" => guest_fn::TABLE_CELL_REGISTER,
        "_IOSGuestTableCellUnregister" => guest_fn::TABLE_CELL_UNREGISTER,
        "_IOSGuestCollectionCellRegister" => guest_fn::COLLECTION_CELL_REGISTER,
        "_IOSGuestCollectionCellUnregister" => guest_fn::COLLECTION_CELL_UNREGISTER,
        "_IOSGuestScrollSetContentSize" => guest_fn::SCROLL_SET_CONTENT_SIZE,
        "_IOSGuestScrollSetContentOffset" => guest_fn::SCROLL_SET_CONTENT_OFFSET,
        "_IOSGuestViewSyncFrame" => guest_fn::VIEW_SYNC_FRAME,
        "_IOSGuestBarSetBarTintColor" => guest_fn::BAR_SET_BAR_TINT,
        "_IOSGuestStringDraw" => guest_fn::STRING_DRAW,
        "_IOSGuestStringSize" => guest_fn::STRING_SIZE,
        "_IOSGuestControlSetState" => guest_fn::CONTROL_SET_STATE,
        "_IOSGuestSwitchSetOn" => guest_fn::SWITCH_SET_ON,
        "_IOSGuestSwitchSetTint" => guest_fn::SWITCH_SET_TINT,
        "_IOSGuestSwitchSetImage" => guest_fn::SWITCH_SET_IMAGE,
        "_IOSGuestSwitchSetStyle" => guest_fn::SWITCH_SET_STYLE,
        "_IOSGuestSliderSetValue" => guest_fn::SLIDER_SET_VALUE,
        "_IOSGuestSliderSetRange" => guest_fn::SLIDER_SET_RANGE,
        "_IOSGuestSliderSetContinuous" => guest_fn::SLIDER_SET_CONTINUOUS,
        "_IOSGuestSliderSetTint" => guest_fn::SLIDER_SET_TINT,
        "_IOSGuestSliderSetImage" => guest_fn::SLIDER_SET_IMAGE,
        "_IOSGuestStepperSetValue" => guest_fn::STEPPER_SET_VALUE,
        "_IOSGuestStepperSetProps" => guest_fn::STEPPER_SET_PROPS,
        "_IOSGuestStepperSetImage" => guest_fn::STEPPER_SET_IMAGE,
        "_IOSGuestSegmentedSetCount" => guest_fn::SEGMENTED_SET_COUNT,
        "_IOSGuestSegmentedSetTitle" => guest_fn::SEGMENTED_SET_TITLE,
        "_IOSGuestSegmentedSetImage" => guest_fn::SEGMENTED_SET_IMAGE,
        "_IOSGuestSegmentedSetWidth" => guest_fn::SEGMENTED_SET_WIDTH,
        "_IOSGuestSegmentedSetEnabled" => guest_fn::SEGMENTED_SET_ENABLED,
        "_IOSGuestSegmentedSetSelected" => guest_fn::SEGMENTED_SET_SELECTED,
        "_IOSGuestSegmentedSetProps" => guest_fn::SEGMENTED_SET_PROPS,
        "_IOSGuestSegmentedSetTint" => guest_fn::SEGMENTED_SET_TINT,
        "_IOSGuestProgressSet" => guest_fn::PROGRESS_SET,
        "_IOSGuestProgressSetStyle" => guest_fn::PROGRESS_SET_STYLE,
        "_IOSGuestProgressSetTint" => guest_fn::PROGRESS_SET_TINT,
        "_IOSGuestProgressSetImage" => guest_fn::PROGRESS_SET_IMAGE,
        "_IOSGuestIndicatorSet" => guest_fn::INDICATOR_SET,
        "_IOSGuestIndicatorSetColor" => guest_fn::INDICATOR_SET_COLOR,
        "_IOSGuestTextFieldSetText" => guest_fn::TEXTFIELD_SET_TEXT,
        "_IOSGuestTextFieldSetPlaceholder" => guest_fn::TEXTFIELD_SET_PLACEHOLDER,
        "_IOSGuestTextFieldSetFont" => guest_fn::TEXTFIELD_SET_FONT,
        "_IOSGuestTextFieldSetTextColor" => guest_fn::TEXTFIELD_SET_TEXT_COLOR,
        "_IOSGuestTextFieldSetPropsA" => guest_fn::TEXTFIELD_SET_PROPS_A,
        "_IOSGuestTextFieldSetPropsB" => guest_fn::TEXTFIELD_SET_PROPS_B,
        "_IOSGuestTextFieldSetSideView" => guest_fn::TEXTFIELD_SET_SIDE_VIEW,
        "_IOSGuestTextViewSetText" => guest_fn::TEXTVIEW_SET_TEXT,
        "_IOSGuestTextViewSetFont" => guest_fn::TEXTVIEW_SET_FONT,
        "_IOSGuestTextViewSetTextColor" => guest_fn::TEXTVIEW_SET_TEXT_COLOR,
        "_IOSGuestTextViewSetProps" => guest_fn::TEXTVIEW_SET_PROPS,
        "_IOSGuestTextViewSetKeyboardProps" => guest_fn::TEXTVIEW_SET_KEYBOARD_PROPS,
        "_IOSGuestTextSetDelegate" => guest_fn::TEXT_SET_DELEGATE,
        "_IOSGuestTextSetSelectedRange" => guest_fn::TEXT_SET_SELECTED_RANGE,
        "_IOSGuestTextBecomeFirstResponder" => guest_fn::TEXT_BECOME_FIRST_RESPONDER,
        "_IOSGuestTextResignFirstResponder" => guest_fn::TEXT_RESIGN_FIRST_RESPONDER,
        "_IOSGuestStackSetProps" => guest_fn::STACK_SET_PROPS,
        "_IOSGuestStackAddArranged" => guest_fn::STACK_ADD_ARRANGED,
        "_IOSGuestStackRemoveArranged" => guest_fn::STACK_REMOVE_ARRANGED,
        "_IOSGuestStackSetCustomSpacing" => guest_fn::STACK_SET_CUSTOM_SPACING,
        "_IOSGuestScrollSetDelegate" => guest_fn::SCROLL_SET_DELEGATE,
        "_IOSGuestScrollSetPropsA" => guest_fn::SCROLL_SET_PROPS_A,
        "_IOSGuestScrollSetPropsB" => guest_fn::SCROLL_SET_PROPS_B,
        "_IOSGuestScrollSetInset" => guest_fn::SCROLL_SET_INSET,
        "_IOSGuestScrollSetZoom" => guest_fn::SCROLL_SET_ZOOM,
        "_IOSGuestScrollSetZoomRange" => guest_fn::SCROLL_SET_ZOOM_RANGE,
        "_IOSGuestScrollSetRefresh" => guest_fn::SCROLL_SET_REFRESH,
        "_IOSGuestPickerSetRefs" => guest_fn::PICKER_SET_REFS,
        "_IOSGuestPickerSetComponent" => guest_fn::PICKER_SET_COMPONENT,
        "_IOSGuestPickerSetSelected" => guest_fn::PICKER_SET_SELECTED,
        "_IOSGuestPickerSetShows" => guest_fn::PICKER_SET_SHOWS,
        "_IOSGuestGestureBridge" => guest_fn::GESTURE_BRIDGE,
        _ => return None,
    })
}

/// View kinds the guest dylib reports at creation.
/// Container kinds mirror as plain host views: the guest
/// object owns table/collection/bar behavior, the mirror
/// only presents subviews and takes hit-tests. Bars rebind
/// to the host setup bars through NAV_LINK_BAR/TAB_LINK_BAR.
fn kind_class(kind: u64) -> &'static str {
    match kind {
        1 => "UILabel",
        2 => "UIButton",
        3 => "UIImageView",
        4 => "UIWindow",
        5 => "UIControl",
        6 | 7 | 9 => "UIScrollView",
        12 => "UINavigationBar",
        13 => "UITabBar",
        14 => "UIToolbar",
        15 => "UISwitch",
        16 => "UISlider",
        17 => "UIStepper",
        18 => "UISegmentedControl",
        19 => "UIProgressView",
        20 => "UIActivityIndicatorView",
        21 => "UITextField",
        22 => "UITextView",
        23 => "UIStackView",
        24 => "UIPickerView",
        // WKWebView mirrors as a plain UIView; the guest
        // media bridge paints web content into its layer
        // contents (guest_media.rs render_web).
        25 => "UIView",
        _ => "UIView",
    }
}

pub(crate) fn double_at(gate: &DirectGate, index: usize) -> f64 {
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

/// Host mirror class and kind for a guest recognizer kind:
/// 0 tap, 1 longPress, 2 pan, 3 swipe, 4 pinch,
/// 5 rotation, 6 screenEdgePan, 7 hover.
fn gesture_kind_class(kind: u64) -> (&'static str, uikit::GestureKind) {
    match kind {
        1 => ("UILongPressGestureRecognizer", uikit::GestureKind::LongPress),
        2 => ("UIPanGestureRecognizer", uikit::GestureKind::Pan),
        3 => ("UISwipeGestureRecognizer", uikit::GestureKind::Swipe),
        4 => ("UIPinchGestureRecognizer", uikit::GestureKind::Pinch),
        5 => ("UIRotationGestureRecognizer", uikit::GestureKind::Rotation),
        6 => (
            "UIScreenEdgePanGestureRecognizer",
            uikit::GestureKind::ScreenEdgePan,
        ),
        7 => ("UIHoverGestureRecognizer", uikit::GestureKind::Hover),
        _ => ("UITapGestureRecognizer", uikit::GestureKind::Tap),
    }
}

/// The host mirror handle for a guest recognizer address,
/// creating the mirror on first sight.
fn gesture_mirror(state: &mut HleState, addr: u64, kind: u64) -> u64 {
    if let Some(handle) = state.guest_gestures.get(&addr).copied() {
        return handle;
    }
    let (class, gkind) = gesture_kind_class(kind);
    let handle = state.uikit.alloc_aux(class);
    let gid = uikit::GestureId(handle as u32);
    state.uikit.gestures.insert(
        gid,
        uikit::UIGestureRecognizer {
            id: gid,
            view: uikit::ViewId(0),
            kind: gkind,
            state: uikit::GestureState::Possible,
            taps_required: 1,
            scale: 1.0,
            rotation: 0.0,
            translation_x: 0.0,
            translation_y: 0.0,
            velocity_x: 0.0,
            velocity_y: 0.0,
        },
    );
    state
        .uikit
        .wave2
        .gesture_ext
        .entry(gid)
        .or_insert_with(uikit::wave2::GestureExt::default);
    state.guest_gestures.insert(addr, handle);
    handle
}

/// Slice 4 bridge: one multiplexed C function. Integer
/// args ride x[0..8] as (op, a, b, c, d, e, f, g);
/// doubles ride v0/v1. Ops: 0 created, 1 addTarget,
/// 2 removeTarget, 3 propsA, 4 propsB, 5 propsC,
/// 6 propsD, 7 setName, 8 viewAddGesture,
/// 9 viewRemoveGesture, 10 requireFail, 11 setTranslation,
/// 12 setScaleRotation, 13 reset, 14 textSetAccessory,
/// 15 textScrollToSelection.
fn gesture_bridge(state: &mut HleState, core: &mut BridgeCore, gate: &DirectGate) {
    let x = gate.x;
    let (op, a, b) = (x[0], x[1], x[2]);
    match op {
        0 => {
            gesture_mirror(state, a, x[4]);
        }
        1 => {
            let action = cstr(core, x[3]);
            let targets = state.guest_gesture_targets.entry(a).or_default();
            if !targets.iter().any(|(t, s)| *t == b && *s == action) {
                targets.push((b, action));
            }
        }
        2 => {
            let action = cstr(core, x[3]);
            let has_selector = x[4] != 0;
            if let Some(targets) = state.guest_gesture_targets.get_mut(&a) {
                targets.retain(|(t, s)| {
                    if b != 0 && *t != b {
                        return true;
                    }
                    if has_selector && *s != action {
                        return true;
                    }
                    false
                });
            }
        }
        3 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            let bits = x[4];
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.enabled = bits & 1 != 0;
                ext.cancels_touches = bits & 2 != 0;
                ext.delays_began = bits & 4 != 0;
                ext.delays_ended = bits & 8 != 0;
                ext.requires_exclusive = bits & 16 != 0;
            }
            if b != 0 {
                state.guest_gesture_delegates.insert(a, b);
            } else {
                state.guest_gesture_delegates.remove(&a);
            }
        }
        4 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(g) = state.uikit.gestures.get_mut(&gid) {
                g.taps_required = (x[4] as u32).max(1);
            }
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.number_of_touches_required = x[5] as i64;
                ext.minimum_touches = x[6] as i64;
                ext.maximum_touches = x[7] as i64;
            }
        }
        5 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.minimum_press_duration = double_at(gate, 0);
                ext.allowable_movement = double_at(gate, 1) as f32;
            }
        }
        6 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.direction = x[4];
                ext.edges = x[5];
                ext.button_mask = x[6];
            }
        }
        7 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            let name = if x[4] != 0 { cstr(core, x[3]) } else { String::new() };
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.name = name;
            }
        }
        8 => {
            let handle = gesture_mirror(state, b, 0);
            if let Some((view_handle, _)) = mirror(state, core, a) {
                let _ = uikit::wave2::misc::attach_gesture(
                    &mut state.uikit,
                    uikit::ViewId(view_handle as u32),
                    handle,
                );
            }
        }
        9 => {
            if let Some(handle) = state.guest_gestures.get(&b).copied() {
                if let Some((view_handle, _)) = mirror(state, core, a) {
                    uikit::wave2::misc::detach_gesture(
                        &mut state.uikit,
                        uikit::ViewId(view_handle as u32),
                        handle,
                    );
                }
            }
        }
        10 => {
            let handle = gesture_mirror(state, a, 0);
            let other = gesture_mirror(state, b, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                if !ext.fail_requirements.contains(&other) {
                    ext.fail_requirements.push(other);
                }
            }
        }
        11 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.translation = (double_at(gate, 0) as f32, double_at(gate, 1) as f32);
            }
        }
        12 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.scale = double_at(gate, 0);
                ext.rotation = double_at(gate, 1);
            }
        }
        13 => {
            let handle = gesture_mirror(state, a, 0);
            let gid = uikit::GestureId(handle as u32);
            if let Some(ext) = state.uikit.wave2.gesture_ext.get_mut(&gid) {
                ext.state = 0;
                ext.tap_count = 0;
            }
            state
                .uikit
                .wave2
                .pending_tap_failures
                .retain(|(pending, _)| *pending != gid);
        }
        14 => {
            if let Some((handle, _)) = mirror(state, core, a) {
                let view = uikit::ViewId(handle as u32);
                if b == 0 {
                    state.uikit.wave2.input_accessory_views.remove(&view);
                } else if let Some((acc_handle, _)) = mirror(state, core, b) {
                    state
                        .uikit
                        .wave2
                        .input_accessory_views
                        .insert(view, uikit::ViewId(acc_handle as u32));
                }
            }
        }
        15 => {
            text_scroll_to_selection(state, core, a);
        }
        _ => {}
    }
}

/// Scroll a text view so the caret line is visible, using
/// the host wrap the renderer uses.
fn text_scroll_to_selection(state: &mut HleState, core: &mut BridgeCore, addr: u64) {
    let Some((handle, _)) = mirror(state, core, addr) else {
        return;
    };
    let view = uikit::ViewId(handle as u32);
    let (text, font, caret, inset) = {
        let Some(te) = state.uikit.wave2.text_view_ext.get(&view) else {
            return;
        };
        (
            te.text.clone(),
            te.font.clone(),
            te.selected_range.0,
            te.text_container_inset,
        )
    };
    let frame = match state.uikit.view(view) {
        Ok(v) => v.frame,
        Err(_) => return,
    };
    let width = (frame.width() - inset.1 - inset.3).max(1.0);
    let lines = uikit::wave2::text::wrap_text(&text, &font, width);
    let mut line = 0usize;
    let mut consumed = 0usize;
    for (i, l) in lines.iter().enumerate() {
        let len = l.chars().count();
        if caret <= consumed + len {
            line = i;
            break;
        }
        consumed += len + 1;
        line = i + 1;
    }
    let line_height = font.line_height();
    let caret_top = inset.0 + line as f32 * line_height;
    let caret_bottom = caret_top + line_height;
    let height = frame.height();
    if let Some(scroll) = state.uikit.scroll_views.get_mut(&view) {
        let mut offset = scroll.content_offset;
        if caret_top < offset.y {
            offset.y = caret_top;
        } else if caret_bottom > offset.y + height {
            offset.y = caret_bottom - height;
        }
        scroll.content_offset = offset;
    }
}

fn mirror(state: &mut HleState, core: &mut BridgeCore, addr: u64) -> Option<(u64, &'static str)> {
    if addr == 0 {
        return None;
    }
    let kind = state.guest_view_kinds.get(&addr).copied().unwrap_or(0);
    if let Some(handle) = state.guest_views.get(&addr).copied() {
        // The mirror's own host class wins over the recorded
        // kind: a mirror created on demand (before the
        // creation bridge ran) has no kind entry, and
        // dispatching control selectors as UIView misses.
        let class = match state.uikit.handle_class(handle).as_deref() {
            Some("UIButton") => "UIButton",
            Some("UILabel") => "UILabel",
            Some("UIWindow") => "UIWindow",
            Some("UIImageView") => "UIImageView",
            Some("UIControl") => "UIControl",
            Some("UISwitch") => "UISwitch",
            Some("UISlider") => "UISlider",
            Some("UITableView") => "UITableView",
            Some("UICollectionView") => "UICollectionView",
            Some("UIScrollView") => "UIScrollView",
            Some("UITextField") => "UITextField",
            Some("UITextView") => "UITextView",
            Some("UIStepper") => "UIStepper",
            Some("UISegmentedControl") => "UISegmentedControl",
            Some("UIProgressView") => "UIProgressView",
            Some("UIActivityIndicatorView") => "UIActivityIndicatorView",
            Some("UIStackView") => "UIStackView",
            Some("UIPickerView") => "UIPickerView",
            Some("UINavigationBar") => "UINavigationBar",
            Some("UITabBar") => "UITabBar",
            Some("UIToolbar") => "UIToolbar",
            _ => kind_class(kind),
        };
        return Some((handle, class));
    }
    // Host objects added into a guest hierarchy (a stub
    // UITableView under a guest view) are their own mirror:
    // the bridge handle is the host view itself.
    if let Some((class, handle)) = core.lookup_object(addr) {
        let class = match class.as_str() {
            "UILabel" => "UILabel",
            "UIButton" => "UIButton",
            "UIWindow" => "UIWindow",
            "UITableView" => "UITableView",
            "UICollectionView" => "UICollectionView",
            "UIScrollView" => "UIScrollView",
            "UIImageView" => "UIImageView",
            _ => "UIView",
        };
        return Some((handle, class));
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

fn font_handle(state: &mut HleState, gate: &DirectGate) -> u64 {
    let size = double_at(gate, 0);
    let weight = double_at(gate, 1);
    let italic = gate.x[1] != 0;
    let mono = gate.x[2] != 0;
    let font = if mono {
        state.uikit.dispatch_class(
            "UIFont",
            "monospacedSystemFontOfSize:weight:",
            &[DispatchArg::Number(size), DispatchArg::Number(weight)],
        )
    } else if italic {
        state
            .uikit
            .dispatch_class("UIFont", "italicSystemFontOfSize:", &[DispatchArg::Number(size)])
    } else {
        state.uikit.dispatch_class(
            "UIFont",
            "systemFontOfSize:weight:",
            &[DispatchArg::Number(size), DispatchArg::Number(weight)],
        )
    };
    match font {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => 0,
    }
}

/// Image kinds the guest dylib reports: 0 none, 1 symbol,
/// 2 named bundle image, 3 data image (host token).
pub(crate) fn image_handle(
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

pub(crate) fn cstr(core: &BridgeCore, addr: u64) -> String {
    if addr == 0 {
        return String::new();
    }
    core.read_cstr(addr).unwrap_or_default()
}

/// Guest controller addresses from a guest id array.
pub(crate) fn guest_addr_array(core: &BridgeCore, addr: u64, count: u64) -> Vec<u64> {
    let mut addrs = Vec::new();
    for i in 0..count.min(1024) {
        match core.read_u64(addr + i * 8) {
            Ok(value) if value != 0 => addrs.push(value),
            _ => break,
        }
    }
    addrs
}

fn object_of(value: Result<DispatchValue, uikit::UIKitError>) -> u64 {
    match value {
        Ok(DispatchValue::Object(handle)) => handle,
        _ => 0,
    }
}

fn nav_item_handle(state: &mut HleState, vc_handle: u64) -> u64 {
    object_of(
        state
            .uikit
            .dispatch_value("UIViewController", "navigationItem", vc_handle, &[]),
    )
}

fn tab_item_handle(state: &mut HleState, vc_handle: u64) -> u64 {
    object_of(
        state
            .uikit
            .dispatch_value("UIViewController", "tabBarItem", vc_handle, &[]),
    )
}

/// Refresh the host navigation bar title when the guest
/// controller is the visible top of its navigation stack:
/// the bar snapshots titles at push/pop, so a later guest
/// title change needs this push.
fn sync_nav_bar_title(state: &mut HleState, vc_handle: u64) {
    let cid = uikit::ControllerId(vc_handle as u32);
    let Some(parent) = state.uikit.controller_ext(cid).parent else {
        return;
    };
    let nav = uikit::NavigationControllerId(parent.0);
    let is_top = state
        .uikit
        .nav_controllers
        .get(&nav)
        .and_then(|n| n.stack.last().copied())
        == Some(cid);
    if !is_top {
        return;
    }
    let Some(bar) = state
        .uikit
        .wave2
        .nav_ext
        .get(&nav)
        .and_then(|ext| ext.nav_bar)
    else {
        return;
    };
    let item = nav_item_handle(state, vc_handle);
    let title = match state.uikit.dispatch_value("UINavigationItem", "title", item, &[]) {
        Ok(DispatchValue::Text(text)) if !text.is_empty() => text,
        _ => state.uikit.controller_ext(cid).title.clone(),
    };
    dispatch(
        state,
        "UINavigationBar",
        "setTitle:",
        bar.0 as u64,
        &[DispatchArg::Text(title)],
    );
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
        guest_fn::DRAIN_PENDING => {
            drain_uikit_pending(cell, core);
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::TEXT_BECOME_FIRST_RESPONDER => {
            let focused = crate::hle_dispatch::guest_text_focus(cell, core, x[0]);
            gate.x[0] = u64::from(focused);
            return Ok(());
        }
        guest_fn::TEXT_RESIGN_FIRST_RESPONDER => {
            let resigned = crate::hle_dispatch::guest_text_resign(cell, core, x[0]);
            gate.x[0] = u64::from(resigned);
            return Ok(());
        }
        guest_fn::NAV_PUSH => {
            let (nav_addr, vc_addr, animated) = (x[0], x[1], x[2] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            let vc_handle = guest_controller_handle(cell, core, vc_addr);
            if vc_addr != 0 {
                drive_guest_view_load(cell, core, vc_addr)?;
            }
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "pushViewController:animated:",
                    nav_handle,
                    &[DispatchArg::Object(vc_handle), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_POP => {
            let (nav_addr, animated) = (x[0], x[1] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "popViewControllerAnimated:",
                    nav_handle,
                    &[DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_POP_TO => {
            let (nav_addr, vc_addr, animated) = (x[0], x[1], x[2] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            let vc_handle = guest_controller_handle(cell, core, vc_addr);
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "popToViewController:animated:",
                    nav_handle,
                    &[DispatchArg::Object(vc_handle), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_POP_TO_ROOT => {
            let (nav_addr, animated) = (x[0], x[1] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "popToRootViewControllerAnimated:",
                    nav_handle,
                    &[DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_SET_STACK => {
            let (nav_addr, animated) = (x[0], x[3] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            let addrs = guest_addr_array(core, x[1], x[2]);
            let mut handles = Vec::new();
            for addr in &addrs {
                handles.push(guest_controller_handle(cell, core, *addr));
            }
            if let Some(top) = addrs.last() {
                drive_guest_view_load(cell, core, *top)?;
            }
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "setViewControllers:animated:",
                    nav_handle,
                    &[DispatchArg::Objects(handles), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_SET_BAR_HIDDEN => {
            let (nav_addr, hidden, animated) = (x[0], x[1] != 0, x[2] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "setNavigationBarHidden:animated:",
                    nav_handle,
                    &[DispatchArg::Bool(hidden), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::NAV_SET_TOOLBAR_HIDDEN => {
            let (nav_addr, hidden, animated) = (x[0], x[1] != 0, x[2] != 0);
            let nav_handle = guest_controller_handle(cell, core, nav_addr);
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UINavigationController",
                    "setToolbarHidden:animated:",
                    nav_handle,
                    &[DispatchArg::Bool(hidden), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::TAB_SET_CONTROLLERS => {
            let (tab_addr, animated) = (x[0], x[3] != 0);
            let tab_handle = guest_controller_handle(cell, core, tab_addr);
            let addrs = guest_addr_array(core, x[1], x[2]);
            let mut handles = Vec::new();
            for addr in &addrs {
                handles.push(guest_controller_handle(cell, core, *addr));
            }
            // The selected controller's view loads before the
            // host attach so its content builds guest-side.
            let selected = {
                let state = cell.borrow();
                state
                    .uikit
                    .tab_controllers
                    .get(&uikit::TabBarControllerId(tab_handle as u32))
                    .map(|t| t.selected_index)
                    .unwrap_or(0)
            };
            if let Some(addr) = addrs.get(selected) {
                drive_guest_view_load(cell, core, *addr)?;
            }
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UITabBarController",
                    "setViewControllers:animated:",
                    tab_handle,
                    &[DispatchArg::Objects(handles), DispatchArg::Bool(animated)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::TAB_SELECT => {
            let (tab_addr, index) = (x[0], x[1] as i64);
            let tab_handle = guest_controller_handle(cell, core, tab_addr);
            let target_addr = {
                let state = cell.borrow();
                let target = state
                    .uikit
                    .tab_controllers
                    .get(&uikit::TabBarControllerId(tab_handle as u32))
                    .and_then(|t| t.controllers.get(index.max(0) as usize).copied());
                target.and_then(|cid| {
                    crate::hle_dispatch::guest_controller_addr(&state, cid.0 as u64)
                })
            };
            if let Some(addr) = target_addr {
                drive_guest_view_load(cell, core, addr)?;
            }
            {
                let mut state = cell.borrow_mut();
                dispatch(
                    &mut state,
                    "UITabBarController",
                    "setSelectedIndex:",
                    tab_handle,
                    &[DispatchArg::Int(index)],
                );
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::VIEW_CONTROLLER_SET_VIEW => {
            let (vc_addr, view_addr) = (x[0], x[1]);
            let vc_handle = guest_controller_handle(cell, core, vc_addr);
            let mut state = cell.borrow_mut();
            let view_handle = mirror(&mut state, core, view_addr).map(|(h, _)| h).unwrap_or(0);
            if vc_handle != 0 {
                // A container may already have attached a
                // host-created placeholder view for this
                // controller; the guest view takes its place
                // in the hierarchy instead of orphaning the
                // attachment.
                let old_handle = match state
                    .uikit
                    .dispatch_value("UIViewController", "view", vc_handle, &[])
                {
                    Ok(DispatchValue::Object(handle)) => handle,
                    _ => 0,
                };
                let old_place = if old_handle != 0 && old_handle != view_handle {
                    state
                        .uikit
                        .view(uikit::ViewId(old_handle as u32))
                        .ok()
                        .and_then(|old| {
                            old.superview.map(|superview| {
                                let index = state
                                    .uikit
                                    .view(superview)
                                    .map(|parent| {
                                        parent
                                            .subviews
                                            .iter()
                                            .position(|child| child.0 as u64 == old_handle)
                                            .unwrap_or(parent.subviews.len())
                                    })
                                    .unwrap_or(0);
                                (superview.0 as u64, index)
                            })
                        })
                } else {
                    None
                };
                dispatch(
                    &mut state,
                    "UIViewController",
                    "setView:",
                    vc_handle,
                    &[DispatchArg::Object(view_handle)],
                );
                // Container chrome (bars, attached content)
                // lives in the placeholder view; move it into
                // the guest view so the hierarchy stays whole.
                if old_handle != 0 && old_handle != view_handle && view_handle != 0 {
                    let moved: Vec<u64> = state
                        .uikit
                        .view(uikit::ViewId(old_handle as u32))
                        .map(|old| old.subviews.iter().map(|v| v.0 as u64).collect())
                        .unwrap_or_default();
                    for (index, child) in moved.iter().enumerate() {
                        dispatch(
                            &mut state,
                            "UIView",
                            "insertSubview:atIndex:",
                            view_handle,
                            &[
                                DispatchArg::Object(*child),
                                DispatchArg::Int(index as i64),
                            ],
                        );
                    }
                }
                if let Some((superview, index)) = old_place {
                    if view_handle != 0 {
                        dispatch(
                            &mut state,
                            "UIView",
                            "insertSubview:atIndex:",
                            superview,
                            &[
                                DispatchArg::Object(view_handle),
                                DispatchArg::Int(index as i64),
                            ],
                        );
                    }
                    dispatch(
                        &mut state,
                        "UIView",
                        "removeFromSuperview",
                        old_handle,
                        &[],
                    );
                }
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
            if addr != 0 {
                // Record the kind even when an on-demand
                // mirror already exists for this view.
                state.guest_view_kinds.insert(addr, kind);
            }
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
            } else if addr != 0 {
                // An on-demand mirror predates creation (a
                // dispatch during kind detection created it
                // with a zero frame); apply the creation
                // frame now.
                if let Some(handle) = state.guest_views.get(&addr).copied() {
                    dispatch(&mut state, class, "initWithFrame:", handle, &[rect_arg(gate)]);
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
        guest_fn::NAV_LINK_BAR => {
            // Rebind the guest bar addresses to the host
            // setup bars so bar rendering and tap layout stay
            // single-sourced on the host mirror.
            drop(state);
            let nav_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let bar = object_of(state.uikit.dispatch_value(
                "UINavigationController",
                "navigationBar",
                nav_handle,
                &[],
            ));
            let toolbar = object_of(state.uikit.dispatch_value(
                "UINavigationController",
                "toolbar",
                nav_handle,
                &[],
            ));
            if x[1] != 0 && bar != 0 {
                state.guest_views.insert(x[1], bar);
                state.guest_view_kinds.insert(x[1], 12);
            }
            if x[2] != 0 && toolbar != 0 {
                state.guest_views.insert(x[2], toolbar);
                state.guest_view_kinds.insert(x[2], 14);
            }
        }
        guest_fn::TAB_LINK_BAR => {
            drop(state);
            let tab_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let bar = object_of(state.uikit.dispatch_value(
                "UITabBarController",
                "tabBar",
                tab_handle,
                &[],
            ));
            if x[1] != 0 && bar != 0 {
                state.guest_views.insert(x[1], bar);
                state.guest_view_kinds.insert(x[1], 13);
            }
        }
        guest_fn::VC_SET_TITLE => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let title = cstr(core, x[1]);
            dispatch(
                &mut state,
                "UIViewController",
                "setTitle:",
                vc_handle,
                &[DispatchArg::Text(title)],
            );
            sync_nav_bar_title(&mut state, vc_handle);
        }
        guest_fn::VC_SET_TAB_ITEM => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = tab_item_handle(&mut state, vc_handle);
            if item != 0 {
                let title = cstr(core, x[1]);
                dispatch(
                    &mut state,
                    "UITabBarItem",
                    "setTitle:",
                    item,
                    &[DispatchArg::Text(title)],
                );
                let badge = if x[3] != 0 {
                    DispatchArg::Text(cstr(core, x[2]))
                } else {
                    DispatchArg::Object(0)
                };
                dispatch(&mut state, "UITabBarItem", "setBadgeValue:", item, &[badge]);
            }
        }
        guest_fn::VC_SET_TAB_ITEM_IMAGE => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = tab_item_handle(&mut state, vc_handle);
            if item != 0 {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[5],
                );
                let selector = if x[1] != 0 { "setSelectedImage:" } else { "setImage:" };
                dispatch(
                    &mut state,
                    "UITabBarItem",
                    selector,
                    item,
                    &[DispatchArg::Object(image)],
                );
            }
        }
        guest_fn::NAVITEM_SET_TITLE => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                let title = if x[2] != 0 {
                    DispatchArg::Text(cstr(core, x[1]))
                } else {
                    DispatchArg::Object(0)
                };
                dispatch(&mut state, "UINavigationItem", "setTitle:", item, &[title]);
            }
            sync_nav_bar_title(&mut state, vc_handle);
        }
        guest_fn::NAVITEM_SET_BACK_TITLE => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                if x[2] != 0 {
                    let back = object_of(
                        state.uikit.dispatch_class("UIBarButtonItem", "alloc", &[]),
                    );
                    let back = object_of(state.uikit.dispatch_value(
                        "UIBarButtonItem",
                        "initWithTitle:style:target:action:",
                        back,
                        &[
                            DispatchArg::Text(cstr(core, x[1])),
                            DispatchArg::Int(0),
                            DispatchArg::Object(0),
                            DispatchArg::Text(String::new()),
                        ],
                    ));
                    dispatch(
                        &mut state,
                        "UINavigationItem",
                        "setBackBarButtonItem:",
                        item,
                        &[DispatchArg::Object(back)],
                    );
                } else {
                    dispatch(
                        &mut state,
                        "UINavigationItem",
                        "setBackBarButtonItem:",
                        item,
                        &[DispatchArg::Object(0)],
                    );
                }
            }
        }
        guest_fn::NAVITEM_SET_HIDES_BACK => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                dispatch(
                    &mut state,
                    "UINavigationItem",
                    "setHidesBackButton:",
                    item,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::NAVITEM_SET_BAR_ITEM => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                let system_item = x[3] as i64;
                let alloc = object_of(
                    state.uikit.dispatch_class("UIBarButtonItem", "alloc", &[]),
                );
                let bar_item = if system_item >= 0 {
                    object_of(state.uikit.dispatch_value(
                        "UIBarButtonItem",
                        "initWithBarButtonSystemItem:target:action:",
                        alloc,
                        &[
                            DispatchArg::Int(system_item),
                            DispatchArg::Object(x[5]),
                            DispatchArg::Text(cstr(core, x[6])),
                        ],
                    ))
                } else {
                    object_of(state.uikit.dispatch_value(
                        "UIBarButtonItem",
                        "initWithTitle:style:target:action:",
                        alloc,
                        &[
                            DispatchArg::Text(cstr(core, x[2])),
                            DispatchArg::Int(x[4] as i64),
                            DispatchArg::Object(x[5]),
                            DispatchArg::Text(cstr(core, x[6])),
                        ],
                    ))
                };
                let selector = if x[1] == 0 {
                    "setLeftBarButtonItem:"
                } else {
                    "setRightBarButtonItem:"
                };
                dispatch(
                    &mut state,
                    "UINavigationItem",
                    selector,
                    item,
                    &[DispatchArg::Object(bar_item)],
                );
            }
        }
        guest_fn::NAVITEM_SET_BAR_ITEM_IMAGE => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                let getter = if x[1] == 0 { "leftBarButtonItem" } else { "rightBarButtonItem" };
                let bar_item = object_of(
                    state
                        .uikit
                        .dispatch_value("UINavigationItem", getter, item, &[]),
                );
                if bar_item != 0 {
                    let name = cstr(core, x[2]);
                    let image = image_handle(
                        &mut state,
                        x[4],
                        &name,
                        double_at(gate, 0),
                        double_at(gate, 1),
                        x[3] as i64,
                        x[5],
                    );
                    dispatch(
                        &mut state,
                        "UIBarButtonItem",
                        "setImage:",
                        bar_item,
                        &[DispatchArg::Object(image)],
                    );
                }
            }
        }
        guest_fn::NAVITEM_CLEAR_BAR_ITEM => {
            drop(state);
            let vc_handle = guest_controller_handle(cell, core, x[0]);
            state = cell.borrow_mut();
            let item = nav_item_handle(&mut state, vc_handle);
            if item != 0 {
                let selector = if x[1] == 0 {
                    "setLeftBarButtonItem:"
                } else {
                    "setRightBarButtonItem:"
                };
                dispatch(
                    &mut state,
                    "UINavigationItem",
                    selector,
                    item,
                    &[DispatchArg::Object(0)],
                );
            }
        }
        guest_fn::TABLE_CELL_REGISTER => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                state
                    .guest_cells
                    .insert(handle, (x[1], x[2] as i64, x[3] as i64, false));
            }
        }
        guest_fn::TABLE_CELL_UNREGISTER => {
            if let Some(handle) = state.guest_views.get(&x[0]).copied() {
                state.guest_cells.remove(&handle);
            }
        }
        guest_fn::COLLECTION_CELL_REGISTER => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                state
                    .guest_cells
                    .insert(handle, (x[1], x[2] as i64, x[3] as i64, true));
            }
        }
        guest_fn::COLLECTION_CELL_UNREGISTER => {
            if let Some(handle) = state.guest_views.get(&x[0]).copied() {
                state.guest_cells.remove(&handle);
            }
        }
        guest_fn::SCROLL_SET_CONTENT_SIZE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIScrollView",
                    "setContentSize:",
                    handle,
                    &[DispatchArg::Size(coregraphics::CGSize::new(
                        double_at(gate, 0) as f32,
                        double_at(gate, 1) as f32,
                    ))],
                );
            }
        }
        guest_fn::SCROLL_SET_CONTENT_OFFSET => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIScrollView",
                    "setContentOffset:",
                    handle,
                    &[DispatchArg::Point(coregraphics::CGPoint::new(
                        double_at(gate, 0) as f32,
                        double_at(gate, 1) as f32,
                    ))],
                );
            }
        }
        guest_fn::VIEW_SYNC_FRAME => {
            let mut values = [0.0f64; 4];
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                if let Ok(DispatchValue::Rect(rect)) =
                    state.uikit.dispatch_value(class, "frame", handle, &[])
                {
                    values = [
                        rect.origin.x as f64,
                        rect.origin.y as f64,
                        rect.size.width as f64,
                        rect.size.height as f64,
                    ];
                }
            }
            drop(state);
            for (i, value) in values.iter().enumerate() {
                gate.v[i] = value.to_bits() as u128;
            }
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::BAR_SET_BAR_TINT => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    class,
                    "setBarTintColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::STRING_DRAW => {
            // Integer args pack x0 utf8, x1 inRect, x2
            // italic, x3 mono, x4 packed RGBA, x5
            // alignment; FP args pack v0..v3 rect, v4
            // size, v5 weight. The gate carries eight FP
            // registers, so color travels packed.
            let text = cstr(core, x[0]);
            let cg_font = coregraphics::CGFont::styled(
                "Helvetica",
                double_at(gate, 4) as f32,
                double_at(gate, 5) as f32,
                x[2] != 0,
                x[3] != 0,
                false,
            );
            let packed = x[4] as u32;
            let color = coregraphics::CGColor::new(
                ((packed >> 24) & 0xff) as f32 / 255.0,
                ((packed >> 16) & 0xff) as f32 / 255.0,
                ((packed >> 8) & 0xff) as f32 / 255.0,
                (packed & 0xff) as f32 / 255.0,
            );
            let origin = coregraphics::CGPoint::new(
                double_at(gate, 0) as f32,
                double_at(gate, 1) as f32,
            );
            let rect = if x[1] != 0 {
                Some(coregraphics::CGRect::new(
                    origin.x,
                    origin.y,
                    double_at(gate, 2) as f32,
                    double_at(gate, 3) as f32,
                ))
            } else {
                None
            };
            crate::hle_dispatch::guest_draw_string(
                &mut state,
                &text,
                &cg_font,
                color,
                origin,
                rect,
                x[5] as i64,
            );
        }
        guest_fn::STRING_SIZE => {
            let text = cstr(core, x[0]);
            let cg_font = coregraphics::CGFont::styled(
                "Helvetica",
                double_at(gate, 0) as f32,
                double_at(gate, 1) as f32,
                x[1] != 0,
                x[2] != 0,
                false,
            );
            let (w, h) = crate::hle_dispatch::guest_measure_string(&text, &cg_font);
            drop(state);
            gate.v[0] = w.to_bits() as u128;
            gate.v[1] = h.to_bits() as u128;
            gate.x[0] = 0;
            return Ok(());
        }
        guest_fn::CONTROL_SET_STATE => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setSelected:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setHighlighted:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0)],
                );
            }
        }
        guest_fn::SWITCH_SET_ON => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISwitch",
                    "setOn:animated:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0), DispatchArg::Bool(false)],
                );
            }
        }
        guest_fn::SWITCH_SET_TINT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[2]);
                let selector = match x[1] {
                    0 => "setOnTintColor:",
                    1 => "setThumbTintColor:",
                    _ => "setTintColor:",
                };
                dispatch(
                    &mut state,
                    "UISwitch",
                    selector,
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::SWITCH_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[5],
                );
                let selector = if x[1] == 0 { "setOnImage:" } else { "setOffImage:" };
                dispatch(
                    &mut state,
                    "UISwitch",
                    selector,
                    handle,
                    &[DispatchArg::Object(image)],
                );
            }
        }
        guest_fn::SWITCH_SET_STYLE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISwitch",
                    "setPreferredStyle:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::SLIDER_SET_VALUE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISlider",
                    "setValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
            }
        }
        guest_fn::SLIDER_SET_RANGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISlider",
                    "setMinimumValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
                dispatch(
                    &mut state,
                    "UISlider",
                    "setMaximumValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 1))],
                );
            }
        }
        guest_fn::SLIDER_SET_CONTINUOUS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISlider",
                    "setContinuous:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::SLIDER_SET_TINT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[2]);
                let selector = match x[1] {
                    0 => "setMinimumTrackTintColor:",
                    1 => "setMaximumTrackTintColor:",
                    _ => "setThumbTintColor:",
                };
                dispatch(
                    &mut state,
                    "UISlider",
                    selector,
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::SLIDER_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[6],
                );
                match x[1] {
                    0 => dispatch(
                        &mut state,
                        "UISlider",
                        "setMinimumValueImage:",
                        handle,
                        &[DispatchArg::Object(image)],
                    ),
                    1 => dispatch(
                        &mut state,
                        "UISlider",
                        "setMaximumValueImage:",
                        handle,
                        &[DispatchArg::Object(image)],
                    ),
                    2 => dispatch(
                        &mut state,
                        "UISlider",
                        "setMinimumTrackImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                    3 => dispatch(
                        &mut state,
                        "UISlider",
                        "setMaximumTrackImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                    _ => dispatch(
                        &mut state,
                        "UISlider",
                        "setThumbImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                }
            }
        }
        guest_fn::STEPPER_SET_VALUE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
            }
        }
        guest_fn::STEPPER_SET_PROPS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setMinimumValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setMaximumValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 1))],
                );
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setStepValue:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 2))],
                );
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setWraps:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setAutorepeat:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0)],
                );
                dispatch(
                    &mut state,
                    "UIStepper",
                    "setContinuous:",
                    handle,
                    &[DispatchArg::Bool(x[3] != 0)],
                );
            }
        }
        guest_fn::STEPPER_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[6],
                );
                match x[1] {
                    0 => dispatch(
                        &mut state,
                        "UIStepper",
                        "setIncrementImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                    1 => dispatch(
                        &mut state,
                        "UIStepper",
                        "setDecrementImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                    2 => dispatch(
                        &mut state,
                        "UIStepper",
                        "setBackgroundImage:forState:",
                        handle,
                        &[DispatchArg::Object(image), DispatchArg::Int(x[5] as i64)],
                    ),
                    _ => dispatch(
                        &mut state,
                        "UIStepper",
                        "setDividerImage:forLeftSegmentState:rightSegmentState:",
                        handle,
                        &[
                            DispatchArg::Object(image),
                            DispatchArg::Int((x[5] / 16) as i64),
                            DispatchArg::Int((x[5] % 16) as i64),
                        ],
                    ),
                }
            }
        }
        guest_fn::SEGMENTED_SET_COUNT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let count = (x[1] as usize).min(256);
                let view = uikit::ViewId(handle as u32);
                if let Some(ext) = state.uikit.wave2.segmented_ext.get_mut(&view) {
                    ext.segments.resize_with(count, Default::default);
                    ext.widths.resize(count, 0.0);
                    ext.images.resize(count, 0);
                    ext.offsets.resize(count, (0.0, 0.0));
                    ext.enabled_segments.resize(count, true);
                    if ext.selected >= count as i64 {
                        ext.selected = -1;
                    }
                }
                if let Some(control) = state.uikit.segmented_controls.get_mut(&view) {
                    control.segments.resize(count, String::new());
                    if control.selected_segment_index >= count as i32 {
                        control.selected_segment_index = -1;
                    }
                }
            }
        }
        guest_fn::SEGMENTED_SET_TITLE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let title = if x[3] != 0 { cstr(core, x[2]) } else { String::new() };
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setTitle:forSegmentAtIndex:",
                    handle,
                    &[DispatchArg::Text(title), DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::SEGMENTED_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[5],
                );
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setImage:forSegmentAtIndex:",
                    handle,
                    &[DispatchArg::Object(image), DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::SEGMENTED_SET_WIDTH => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setWidth:forSegmentAtIndex:",
                    handle,
                    &[
                        DispatchArg::Number(double_at(gate, 0)),
                        DispatchArg::Int(x[1] as i64),
                    ],
                );
            }
        }
        guest_fn::SEGMENTED_SET_ENABLED => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setEnabled:forSegmentAtIndex:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0), DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::SEGMENTED_SET_SELECTED => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setSelectedSegmentIndex:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::SEGMENTED_SET_PROPS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setMomentary:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    "setApportionsSegmentWidthsByContent:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0)],
                );
            }
        }
        guest_fn::SEGMENTED_SET_TINT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[2]);
                let selector = if x[1] == 0 {
                    "setSelectedSegmentTintColor:"
                } else {
                    "setTintColor:"
                };
                dispatch(
                    &mut state,
                    "UISegmentedControl",
                    selector,
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::PROGRESS_SET => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIProgressView",
                    "setProgress:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
            }
        }
        guest_fn::PROGRESS_SET_STYLE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIProgressView",
                    "setProgressViewStyle:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
            }
        }
        guest_fn::PROGRESS_SET_TINT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[2]);
                let selector = if x[1] == 0 {
                    "setProgressTintColor:"
                } else {
                    "setTrackTintColor:"
                };
                dispatch(
                    &mut state,
                    "UIProgressView",
                    selector,
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::PROGRESS_SET_IMAGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let name = cstr(core, x[2]);
                let image = image_handle(
                    &mut state,
                    x[4],
                    &name,
                    double_at(gate, 0),
                    double_at(gate, 1),
                    x[3] as i64,
                    x[5],
                );
                let selector = if x[1] == 0 { "setProgressImage:" } else { "setTrackImage:" };
                dispatch(
                    &mut state,
                    "UIProgressView",
                    selector,
                    handle,
                    &[DispatchArg::Object(image)],
                );
            }
        }
        guest_fn::INDICATOR_SET => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIActivityIndicatorView",
                    "setActivityIndicatorViewStyle:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UIActivityIndicatorView",
                    "setHidesWhenStopped:",
                    handle,
                    &[DispatchArg::Bool(x[3] != 0)],
                );
                dispatch(
                    &mut state,
                    "UIActivityIndicatorView",
                    if x[2] != 0 { "startAnimating" } else { "stopAnimating" },
                    handle,
                    &[],
                );
            }
        }
        guest_fn::INDICATOR_SET_COLOR => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    "UIActivityIndicatorView",
                    "setColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_TEXT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let text = cstr(core, x[1]);
                dispatch(
                    &mut state,
                    "UITextField",
                    "setText:",
                    handle,
                    &[DispatchArg::Text(text)],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_PLACEHOLDER => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let text = if x[2] != 0 { cstr(core, x[1]) } else { String::new() };
                dispatch(
                    &mut state,
                    "UITextField",
                    "setPlaceholder:",
                    handle,
                    &[DispatchArg::Text(text)],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_FONT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let font = font_handle(&mut state, gate);
                if font != 0 {
                    dispatch(
                        &mut state,
                        "UITextField",
                        "setFont:",
                        handle,
                        &[DispatchArg::Object(font)],
                    );
                }
            }
        }
        guest_fn::TEXTFIELD_SET_TEXT_COLOR => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    "UITextField",
                    "setTextColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_PROPS_A => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UITextField",
                    "setTextAlignment:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setBorderStyle:",
                    handle,
                    &[DispatchArg::Int(x[2] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setSecureTextEntry:",
                    handle,
                    &[DispatchArg::Bool(x[3] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setKeyboardType:",
                    handle,
                    &[DispatchArg::Int(x[4] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setReturnKeyType:",
                    handle,
                    &[DispatchArg::Int(x[5] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setClearButtonMode:",
                    handle,
                    &[DispatchArg::Int(x[6] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setClearsOnBeginEditing:",
                    handle,
                    &[DispatchArg::Bool(x[7] != 0)],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_PROPS_B => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UITextField",
                    "setAutocapitalizationType:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setAutocorrectionType:",
                    handle,
                    &[DispatchArg::Int(x[2] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setSpellCheckingType:",
                    handle,
                    &[DispatchArg::Int(x[3] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setAdjustsFontSizeToFitWidth:",
                    handle,
                    &[DispatchArg::Bool(x[4] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setEnablesReturnKeyAutomatically:",
                    handle,
                    &[DispatchArg::Bool(x[5] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setKeyboardAppearance:",
                    handle,
                    &[DispatchArg::Int(x[6] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    "setMinimumFontSize:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
            }
        }
        guest_fn::TEXTFIELD_SET_SIDE_VIEW => {
            let field = mirror(&mut state, core, x[0]);
            let child = if x[2] != 0 {
                mirror(&mut state, core, x[2]).map(|(handle, _)| handle).unwrap_or(0)
            } else {
                0
            };
            if let Some((handle, _)) = field {
                let (view_selector, mode_selector) = if x[1] == 0 {
                    ("setLeftView:", "setLeftViewMode:")
                } else {
                    ("setRightView:", "setRightViewMode:")
                };
                dispatch(
                    &mut state,
                    "UITextField",
                    view_selector,
                    handle,
                    &[DispatchArg::Object(child)],
                );
                dispatch(
                    &mut state,
                    "UITextField",
                    mode_selector,
                    handle,
                    &[DispatchArg::Int(x[3] as i64)],
                );
            }
        }
        guest_fn::TEXTVIEW_SET_TEXT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let text = cstr(core, x[1]);
                dispatch(
                    &mut state,
                    "UITextView",
                    "setText:",
                    handle,
                    &[DispatchArg::Text(text)],
                );
            }
        }
        guest_fn::TEXTVIEW_SET_FONT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let font = font_handle(&mut state, gate);
                if font != 0 {
                    dispatch(
                        &mut state,
                        "UITextView",
                        "setFont:",
                        handle,
                        &[DispatchArg::Object(font)],
                    );
                }
            }
        }
        guest_fn::TEXTVIEW_SET_TEXT_COLOR => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let color = color_handle(&mut state, gate, x[1]);
                dispatch(
                    &mut state,
                    "UITextView",
                    "setTextColor:",
                    handle,
                    &[DispatchArg::Object(color)],
                );
            }
        }
        guest_fn::TEXTVIEW_SET_PROPS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UITextView",
                    "setTextAlignment:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setEditable:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setSelectable:",
                    handle,
                    &[DispatchArg::Bool(x[3] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setDataDetectorTypes:",
                    handle,
                    &[DispatchArg::Int(x[4] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setClearsOnInsertion:",
                    handle,
                    &[DispatchArg::Bool(x[5] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setAllowsEditingTextAttributes:",
                    handle,
                    &[DispatchArg::Bool(x[6] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setTextContainerInset:",
                    handle,
                    &[DispatchArg::Insets(
                        double_at(gate, 0) as f32,
                        double_at(gate, 1) as f32,
                        double_at(gate, 2) as f32,
                        double_at(gate, 3) as f32,
                    )],
                );
            }
        }
        guest_fn::TEXTVIEW_SET_KEYBOARD_PROPS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UITextView",
                    "setKeyboardType:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setReturnKeyType:",
                    handle,
                    &[DispatchArg::Int(x[2] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setAutocapitalizationType:",
                    handle,
                    &[DispatchArg::Int(x[3] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setAutocorrectionType:",
                    handle,
                    &[DispatchArg::Int(x[4] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setSpellCheckingType:",
                    handle,
                    &[DispatchArg::Int(x[5] as i64)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setSecureTextEntry:",
                    handle,
                    &[DispatchArg::Bool(x[6] != 0)],
                );
                dispatch(
                    &mut state,
                    "UITextView",
                    "setEnablesReturnKeyAutomatically:",
                    handle,
                    &[DispatchArg::Bool(x[7] != 0)],
                );
            }
        }
        guest_fn::TEXT_SET_DELEGATE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let class = if x[2] != 0 { "UITextView" } else { "UITextField" };
                dispatch(
                    &mut state,
                    class,
                    "setDelegate:",
                    handle,
                    &[DispatchArg::Object(x[1])],
                );
            }
        }
        guest_fn::TEXT_SET_SELECTED_RANGE => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let class = if x[3] != 0 { "UITextView" } else { "UITextField" };
                dispatch(
                    &mut state,
                    class,
                    "setSelectedRange:",
                    handle,
                    &[DispatchArg::Range(x[1], x[2])],
                );
            }
        }
        guest_fn::STACK_SET_PROPS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setAxis:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setSpacing:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setDistribution:",
                    handle,
                    &[DispatchArg::Int(x[2] as i64)],
                );
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setAlignment:",
                    handle,
                    &[DispatchArg::Int(x[3] as i64)],
                );
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setBaselineRelativeArrangement:",
                    handle,
                    &[DispatchArg::Bool(x[4] != 0)],
                );
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setLayoutMarginsRelativeArrangement:",
                    handle,
                    &[DispatchArg::Bool(x[5] != 0)],
                );
            }
        }
        guest_fn::STACK_ADD_ARRANGED => {
            let stack = mirror(&mut state, core, x[0]);
            let child = mirror(&mut state, core, x[1]);
            if let (Some((handle, _)), Some((child_handle, _))) = (stack, child) {
                dispatch(
                    &mut state,
                    "UIStackView",
                    "insertArrangedSubview:atIndex:",
                    handle,
                    &[
                        DispatchArg::Object(child_handle),
                        DispatchArg::Int(x[2] as i64),
                    ],
                );
            }
        }
        guest_fn::STACK_REMOVE_ARRANGED => {
            let stack = mirror(&mut state, core, x[0]);
            let child = mirror(&mut state, core, x[1]);
            if let (Some((handle, _)), Some((child_handle, _))) = (stack, child) {
                dispatch(
                    &mut state,
                    "UIStackView",
                    "removeArrangedSubview:",
                    handle,
                    &[DispatchArg::Object(child_handle)],
                );
            }
        }
        guest_fn::STACK_SET_CUSTOM_SPACING => {
            let stack = mirror(&mut state, core, x[0]);
            let child = mirror(&mut state, core, x[1]);
            if let (Some((handle, _)), Some((child_handle, _))) = (stack, child) {
                dispatch(
                    &mut state,
                    "UIStackView",
                    "setCustomSpacing:afterView:",
                    handle,
                    &[
                        DispatchArg::Number(double_at(gate, 0)),
                        DispatchArg::Object(child_handle),
                    ],
                );
            }
        }
        guest_fn::SCROLL_SET_DELEGATE => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setDelegate:",
                    handle,
                    &[DispatchArg::Object(x[1])],
                );
            }
        }
        guest_fn::SCROLL_SET_PROPS_A => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setPagingEnabled:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setBounces:",
                    handle,
                    &[DispatchArg::Bool(x[2] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setAlwaysBounceVertical:",
                    handle,
                    &[DispatchArg::Bool(x[3] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setAlwaysBounceHorizontal:",
                    handle,
                    &[DispatchArg::Bool(x[4] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setScrollEnabled:",
                    handle,
                    &[DispatchArg::Bool(x[5] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setShowsVerticalScrollIndicator:",
                    handle,
                    &[DispatchArg::Bool(x[6] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setShowsHorizontalScrollIndicator:",
                    handle,
                    &[DispatchArg::Bool(x[7] != 0)],
                );
            }
        }
        guest_fn::SCROLL_SET_PROPS_B => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setIndicatorStyle:",
                    handle,
                    &[DispatchArg::Int(x[1] as i64)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setDecelerationRate:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
                dispatch(
                    &mut state,
                    class,
                    "setKeyboardDismissMode:",
                    handle,
                    &[DispatchArg::Int(x[2] as i64)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setContentInsetAdjustmentBehavior:",
                    handle,
                    &[DispatchArg::Int(x[3] as i64)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setDirectionalLockEnabled:",
                    handle,
                    &[DispatchArg::Bool(x[4] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setDelaysContentTouches:",
                    handle,
                    &[DispatchArg::Bool(x[5] != 0)],
                );
                dispatch(
                    &mut state,
                    class,
                    "setCanCancelContentTouches:",
                    handle,
                    &[DispatchArg::Bool(x[6] != 0)],
                );
            }
        }
        guest_fn::SCROLL_SET_INSET => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setContentInset:",
                    handle,
                    &[DispatchArg::Insets(
                        double_at(gate, 0) as f32,
                        double_at(gate, 1) as f32,
                        double_at(gate, 2) as f32,
                        double_at(gate, 3) as f32,
                    )],
                );
            }
        }
        guest_fn::SCROLL_SET_ZOOM => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setZoomScale:animated:",
                    handle,
                    &[
                        DispatchArg::Number(double_at(gate, 0)),
                        DispatchArg::Bool(x[1] != 0),
                    ],
                );
            }
        }
        guest_fn::SCROLL_SET_ZOOM_RANGE => {
            if let Some((handle, class)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    class,
                    "setMinimumZoomScale:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 0))],
                );
                dispatch(
                    &mut state,
                    class,
                    "setMaximumZoomScale:",
                    handle,
                    &[DispatchArg::Number(double_at(gate, 1))],
                );
                dispatch(
                    &mut state,
                    class,
                    "setBouncesZoom:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::SCROLL_SET_REFRESH => {
            let scroll = mirror(&mut state, core, x[0]);
            let refresh = if x[1] != 0 {
                mirror(&mut state, core, x[1]).map(|(handle, _)| handle).unwrap_or(0)
            } else {
                0
            };
            if let Some((handle, class)) = scroll {
                dispatch(
                    &mut state,
                    class,
                    "setRefreshControl:",
                    handle,
                    &[DispatchArg::Object(refresh)],
                );
            }
        }
        guest_fn::PICKER_SET_REFS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIPickerView",
                    "setDataSource:",
                    handle,
                    &[DispatchArg::Object(x[1])],
                );
                dispatch(
                    &mut state,
                    "UIPickerView",
                    "setDelegate:",
                    handle,
                    &[DispatchArg::Object(x[2])],
                );
            }
        }
        guest_fn::PICKER_SET_COMPONENT => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                let component = x[1] as usize;
                let count = (x[2] as usize).min(512);
                let title_addrs = guest_addr_array(core, x[3], count as u64);
                let titles: Vec<String> = title_addrs
                    .iter()
                    .map(|addr| if *addr == 0 { String::new() } else { cstr(core, *addr) })
                    .collect();
                let view = uikit::ViewId(handle as u32);
                if let Some(ext) = state.uikit.wave2.picker_ext.get_mut(&view) {
                    while ext.component_counts.len() <= component {
                        ext.component_counts.push(0);
                        ext.titles.push(Vec::new());
                        ext.component_widths.push(0.0);
                        ext.row_heights.push(44.0);
                        ext.selected.push(-1);
                    }
                    ext.component_counts[component] = count;
                    ext.titles[component] = titles.clone();
                    ext.component_widths[component] = double_at(gate, 0) as f32;
                    ext.row_heights[component] = double_at(gate, 1) as f32;
                    let selected = ext.selected[component];
                    ext.selected[component] = if count == 0 {
                        -1
                    } else if selected < 0 {
                        0
                    } else if selected >= count as i64 {
                        count as i64 - 1
                    } else {
                        selected
                    };
                }
                if let Some(picker) = state.uikit.pickers.get_mut(&view) {
                    while picker.components.len() <= component {
                        picker.components.push(Vec::new());
                        picker.selected_rows.push(-1);
                    }
                    picker.components[component] = titles;
                    let selected = picker.selected_rows[component];
                    picker.selected_rows[component] = if count == 0 {
                        -1
                    } else if selected < 0 {
                        0
                    } else if selected >= count as i32 {
                        count as i32 - 1
                    } else {
                        selected
                    };
                }
            }
        }
        guest_fn::PICKER_SET_SELECTED => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIPickerView",
                    "selectRow:inComponent:animated:",
                    handle,
                    &[
                        DispatchArg::Int(x[1] as i64),
                        DispatchArg::Int(x[2] as i64),
                        DispatchArg::Bool(false),
                    ],
                );
            }
        }
        guest_fn::PICKER_SET_SHOWS => {
            if let Some((handle, _)) = mirror(&mut state, core, x[0]) {
                dispatch(
                    &mut state,
                    "UIPickerView",
                    "setShowsSelectionIndicator:",
                    handle,
                    &[DispatchArg::Bool(x[1] != 0)],
                );
            }
        }
        guest_fn::GESTURE_BRIDGE => {
            gesture_bridge(&mut state, core, gate);
        }
        _ => {}
    }
    gate.x[0] = 0;
    Ok(())
}
