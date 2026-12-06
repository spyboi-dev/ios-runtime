//! Framework Wave 2, containers: navigation/tab/split/page
//! controllers, alerts, activity and picker sheets, popovers
//! and sheets, bars and their items and appearances, and the
//! presentation machinery that drives guest lifecycle.

use super::controls;
use super::text;
use super::*;
use crate::*;

fn dv_int(v: i64) -> DispatchValue {
    DispatchValue::Int(v as u64)
}

/// Object argument as an ObjRef (guest objects stay guest).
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

fn rect_arg(args: &[DispatchArg], i: usize) -> CGRect {
    match args.get(i) {
        Some(DispatchArg::Rect(r)) => *r,
        _ => CGRect::new(0.0, 0.0, 0.0, 0.0),
    }
}

fn attrs_arg(args: &[DispatchArg], i: usize) -> Vec<(String, AttrValue)> {
    match args.get(i) {
        Some(DispatchArg::Attrs(a)) => a.clone(),
        _ => Vec::new(),
    }
}

/// A Class argument arrives as text (class name) or as a class
/// object handle.
fn class_name_arg(rt: &UIKitRuntime, args: &[DispatchArg], i: usize) -> String {
    match args.get(i) {
        Some(DispatchArg::Text(t)) => t.clone(),
        Some(DispatchArg::Object(o)) => rt
            .objc
            .class(ClassId(*o as u32))
            .map(|c| c.name.clone())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn new_view(rt: &mut UIKitRuntime, class: &str) -> ViewId {
    rt.alloc_view(class).unwrap_or(ViewId(0))
}

fn view_frame(rt: &UIKitRuntime, id: ViewId) -> CGRect {
    rt.views.get(&id).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
}

fn set_view_frame(rt: &mut UIKitRuntime, id: ViewId, frame: CGRect) {
    if let Some(v) = rt.views.get_mut(&id) {
        v.set_frame(frame);
    }
}

fn set_view_background(rt: &mut UIKitRuntime, id: ViewId, color: Option<CGColor>) {
    if let Some(v) = rt.views.get_mut(&id) {
        v.background_color = color;
    }
}

fn add_subview(rt: &mut UIKitRuntime, parent: ViewId, child: ViewId) {
    let _ = rt.insert_subview(parent, child, i64::MAX);
}

/// The controller behind an object handle, creating the
/// backing UIViewController entry for lib-allocated container
/// controllers (which only got their specialized map entry).
pub fn ensure_controller(rt: &mut UIKitRuntime, object: u64) -> Option<ControllerId> {
    let cid = ControllerId(object as u32);
    if rt.controllers.contains_key(&cid) {
        return Some(cid);
    }
    let class = if rt.nav_controllers.contains_key(&NavigationControllerId(cid.0)) {
        "UINavigationController"
    } else if rt.tab_controllers.contains_key(&TabBarControllerId(cid.0)) {
        "UITabBarController"
    } else if rt.split_controllers.contains_key(&SplitViewControllerId(cid.0)) {
        "UISplitViewController"
    } else if rt.page_controllers.contains_key(&PageViewControllerId(cid.0)) {
        "UIPageViewController"
    } else if rt.alerts.contains_key(&AlertId(cid.0)) {
        "UIAlertController"
    } else if rt.activities.contains_key(&ActivityId(cid.0)) {
        "UIActivityViewController"
    } else if rt.search_controllers.contains_key(&SearchControllerId(cid.0)) {
        "UISearchController"
    } else if rt.document_pickers.contains_key(&DocumentPickerId(cid.0)) {
        "UIDocumentPickerViewController"
    } else if rt.cloud_sharing.contains_key(&CloudSharingId(cid.0)) {
        "UICloudSharingController"
    } else if rt.reference_libraries.contains_key(&ReferenceLibraryId(cid.0)) {
        "UIReferenceLibraryViewController"
    } else if rt.document_browsers.contains_key(&DocumentBrowserId(cid.0)) {
        "UIDocumentBrowserViewController"
    } else {
        return None;
    };
    // The backing view is a plain UIView; labeling it with
    // the controller class makes bridge receivers resolve
    // as controllers, so view messages miss the UIView
    // chain.
    let view = new_view(rt, "UIView");
    rt.controllers.insert(
        cid,
        UIViewController {
            id: cid,
            class_name: class.to_string(),
            view: Some(view),
            lifecycle: Vec::new(),
            loaded: false,
            memory_warnings: 0,
        },
    );
    setup_controller(rt, cid, class);
    Some(cid)
}

fn controller_class(rt: &UIKitRuntime, cid: ControllerId) -> String {
    rt.controllers
        .get(&cid)
        .map(|c| c.class_name.clone())
        .unwrap_or_default()
}

fn controller_view(rt: &UIKitRuntime, cid: ControllerId) -> Option<ViewId> {
    rt.controllers.get(&cid).and_then(|c| c.view)
}

fn is_kind(rt: &UIKitRuntime, cid: ControllerId, ancestor: &str) -> bool {
    let class = controller_class(rt, cid);
    !class.is_empty() && rt.class_inherits(&class, ancestor)
}

/// Load a controller's view if needed, recording viewDidLoad.
pub fn load_controller_view(rt: &mut UIKitRuntime, controller: ControllerId) -> Result<(), UIKitError> {
    let Some(state) = rt.controllers.get(&controller) else {
        return Ok(());
    };
    if state.loaded && state.view.is_some() {
        return Ok(());
    }
    let view = match state.view {
        Some(v) => v,
        None => {
            let v = new_view(rt, "UIView");
            let _ = rt.init_with_frame(v, main_screen_bounds());
            v
        }
    };
    if let Some(state) = rt.controllers.get_mut(&controller) {
        state.load_view(view);
    }
    rt.wave2.pending_events.push(Wave2Event::ViewDidLoad { controller });
    Ok(())
}

fn ensure_view(rt: &mut UIKitRuntime, cid: ControllerId) -> Option<ViewId> {
    let _ = load_controller_view(rt, cid);
    controller_view(rt, cid)
}

/// The controller that owns a view (itself a controller view),
/// when the view is one.
fn controller_for_view(rt: &UIKitRuntime, view: ViewId) -> Option<ControllerId> {
    rt.controllers
        .iter()
        .find(|(_, c)| c.view == Some(view))
        .map(|(id, _)| *id)
}

/// The window backing view a controller's view ultimately
/// hangs from, or the key window's backing view.
fn window_view_for(rt: &UIKitRuntime, cid: ControllerId) -> Option<ViewId> {
    if let Some(view) = controller_view(rt, cid) {
        let mut current = Some(view);
        for _ in 0..512 {
            let Some(id) = current else { break };
            if rt.windows.contains_key(&WindowId(id.0)) {
                return Some(id);
            }
            current = rt.views.get(&id).and_then(|v| v.superview);
        }
    }
    if rt.wave2.key_window != 0 {
        let id = ViewId(rt.wave2.key_window as u32);
        if rt.views.contains_key(&id) {
            return Some(id);
        }
    }
    rt.windows.keys().next().map(|w| ViewId(w.0))
}

fn window_frame(rt: &UIKitRuntime, cid: ControllerId) -> CGRect {
    if let Some(wv) = window_view_for(rt, cid) {
        let f = view_frame(rt, wv);
        if f.size.width > 0.0 {
            return f;
        }
    }
    main_screen_bounds()
}

// ---------------------------------------------------------------
// Appearance and containment
// ---------------------------------------------------------------

/// Begin an appearance transition: records the will-callback
/// and queues it for the guest.
pub fn begin_appearance(rt: &mut UIKitRuntime, controller: ControllerId, appearing: bool) {
    begin_appearance_animated(rt, controller, appearing, false);
}

fn begin_appearance_animated(rt: &mut UIKitRuntime, controller: ControllerId, appearing: bool, animated: bool) {
    let _ = load_controller_view(rt, controller);
    rt.controller_ext_mut(controller).appearance_depth += 1;
    if let Some(state) = rt.controllers.get_mut(&controller) {
        if appearing {
            state.view_will_appear();
        } else {
            state.view_will_disappear();
        }
    }
    rt.wave2.pending_events.push(if appearing {
        Wave2Event::ViewWillAppear { controller, animated }
    } else {
        Wave2Event::ViewWillDisappear { controller, animated }
    });
    // Automatic appearance forwarding to children.
    let children = rt.controller_ext(controller).children.clone();
    for child in children {
        if controller_view(rt, child)
            .map(|v| rt.views.get(&v).map(|s| s.superview.is_some()).unwrap_or(false))
            .unwrap_or(false)
        {
            begin_appearance_animated(rt, child, appearing, animated);
        }
    }
}

/// End an appearance transition: records the did-callback.
pub fn end_appearance(rt: &mut UIKitRuntime, controller: ControllerId) {
    end_appearance_animated(rt, controller, false);
}

fn end_appearance_animated(rt: &mut UIKitRuntime, controller: ControllerId, animated: bool) {
    let depth = rt.controller_ext(controller).appearance_depth;
    if depth <= 0 {
        return;
    }
    rt.controller_ext_mut(controller).appearance_depth = depth - 1;
    if depth - 1 > 0 {
        return;
    }
    let appearing = rt
        .controllers
        .get(&controller)
        .and_then(|c| c.lifecycle.iter().rev().find(|e| e.starts_with("viewWill")).cloned())
        .map(|e| e == "viewWillAppear")
        .unwrap_or(true);
    if let Some(state) = rt.controllers.get_mut(&controller) {
        if appearing {
            state.view_did_appear();
        } else {
            state.view_did_disappear();
        }
    }
    rt.wave2.pending_events.push(if appearing {
        Wave2Event::ViewDidAppear { controller, animated }
    } else {
        Wave2Event::ViewDidDisappear { controller, animated }
    });
    let children = rt.controller_ext(controller).children.clone();
    for child in children {
        end_appearance_animated(rt, child, animated);
    }
}

fn appear(rt: &mut UIKitRuntime, cid: ControllerId, animated: bool) {
    begin_appearance_animated(rt, cid, true, animated);
    end_appearance_animated(rt, cid, animated);
}

fn disappear(rt: &mut UIKitRuntime, cid: ControllerId, animated: bool) {
    begin_appearance_animated(rt, cid, false, animated);
    end_appearance_animated(rt, cid, animated);
}

/// Whether a controller's last completed appearance state is
/// "appeared".
fn is_appeared(rt: &UIKitRuntime, cid: ControllerId) -> bool {
    rt.controllers
        .get(&cid)
        .and_then(|c| {
            c.lifecycle
                .iter()
                .rev()
                .find(|e| *e == "viewDidAppear" || *e == "viewDidDisappear")
                .cloned()
        })
        .map(|e| e == "viewDidAppear")
        .unwrap_or(false)
}

/// Add a child controller (containment).
pub fn add_child_controller(rt: &mut UIKitRuntime, parent: ControllerId, child: ControllerId) -> Result<(), UIKitError> {
    if parent == child {
        return Ok(());
    }
    if let Some(old) = rt.controller_ext(child).parent {
        if old == parent {
            return Ok(());
        }
        remove_from_parent(rt, child)?;
    }
    rt.controller_ext_mut(child).moving_to_parent = true;
    rt.wave2.pending_events.push(Wave2Event::WillMoveToParent {
        controller: child,
        parent: Some(parent),
    });
    rt.controller_ext_mut(child).parent = Some(parent);
    {
        let ext = rt.controller_ext_mut(parent);
        if !ext.children.contains(&child) {
            ext.children.push(child);
        }
    }
    rt.controller_ext_mut(child).moving_to_parent = false;
    rt.wave2.pending_events.push(Wave2Event::DidMoveToParent {
        controller: child,
        parent: Some(parent),
    });
    Ok(())
}

/// Remove a controller from its parent.
pub fn remove_from_parent(rt: &mut UIKitRuntime, controller: ControllerId) -> Result<(), UIKitError> {
    let Some(parent) = rt.controller_ext(controller).parent else {
        return Ok(());
    };
    rt.controller_ext_mut(controller).moving_from_parent = true;
    rt.wave2.pending_events.push(Wave2Event::WillMoveToParent {
        controller,
        parent: None,
    });
    rt.controller_ext_mut(parent).children.retain(|c| *c != controller);
    rt.controller_ext_mut(controller).parent = None;
    if let Some(view) = controller_view(rt, controller) {
        let _ = rt.remove_view_from_superview(view);
    }
    rt.controller_ext_mut(controller).moving_from_parent = false;
    rt.wave2.pending_events.push(Wave2Event::DidMoveToParent {
        controller,
        parent: None,
    });
    Ok(())
}

/// The nearest ancestor navigation controller.
pub fn ancestor_nav_controller(rt: &UIKitRuntime, controller: ControllerId) -> Option<NavigationControllerId> {
    let mut current = Some(controller);
    for _ in 0..128 {
        let Some(cid) = current else { break };
        if rt.nav_controllers.contains_key(&NavigationControllerId(cid.0)) {
            return Some(NavigationControllerId(cid.0));
        }
        current = rt.controller_ext(cid).parent;
    }
    None
}

/// The nearest ancestor tab bar controller.
pub fn ancestor_tab_controller(rt: &UIKitRuntime, controller: ControllerId) -> Option<TabBarControllerId> {
    let mut current = Some(controller);
    for _ in 0..128 {
        let Some(cid) = current else { break };
        if rt.tab_controllers.contains_key(&TabBarControllerId(cid.0)) {
            return Some(TabBarControllerId(cid.0));
        }
        current = rt.controller_ext(cid).parent;
    }
    None
}

/// The nearest ancestor split view controller.
pub fn ancestor_split_controller(rt: &UIKitRuntime, controller: ControllerId) -> Option<SplitViewControllerId> {
    let mut current = Some(controller);
    for _ in 0..128 {
        let Some(cid) = current else { break };
        if rt.split_controllers.contains_key(&SplitViewControllerId(cid.0)) {
            return Some(SplitViewControllerId(cid.0));
        }
        current = rt.controller_ext(cid).parent;
    }
    None
}

/// The controller's navigation item, created on demand.
pub fn navigation_item_for(rt: &mut UIKitRuntime, controller: ControllerId) -> u64 {
    let existing = rt.controller_ext(controller).nav_item;
    if existing != 0 && rt.wave2.nav_items.contains_key(&existing) {
        return existing;
    }
    let handle = rt.alloc_aux("UINavigationItem");
    rt.wave2.nav_items.insert(
        handle,
        NavItemState {
            owner: Some(controller),
            ..Default::default()
        },
    );
    rt.controller_ext_mut(controller).nav_item = handle;
    handle
}

/// The controller's tab bar item, created on demand.
pub fn tab_bar_item_for(rt: &mut UIKitRuntime, controller: ControllerId) -> u64 {
    let existing = rt.controller_ext(controller).tab_item;
    if existing != 0 && rt.tab_bar_items.contains_key(&existing) {
        return existing;
    }
    let handle = rt.alloc_aux("UITabBarItem");
    rt.tab_bar_items.insert(handle, UITabBarItem::new(""));
    rt.wave2.tab_item_ext.insert(handle, TabItemExt::default());
    rt.controller_ext_mut(controller).tab_item = handle;
    handle
}

/// The controller's edit button item, created on demand.
pub fn edit_button_item_for(rt: &mut UIKitRuntime, controller: ControllerId) -> u64 {
    let existing = rt.controller_ext(controller).edit_button_item;
    if existing != 0 && rt.bar_button_items.contains_key(&existing) {
        return existing;
    }
    let handle = rt.alloc_aux("UIBarButtonItem");
    let mut item = UIBarButtonItem::new("Edit");
    item.system_item = Some(2);
    rt.bar_button_items.insert(handle, item);
    rt.wave2.bar_item_ext.insert(handle, BarItemExt::default());
    rt.controller_ext_mut(controller).edit_button_item = handle;
    handle
}

/// The controller's popover presentation controller.
pub fn popover_for(rt: &mut UIKitRuntime, controller: ControllerId) -> u64 {
    let existing = rt.controller_ext(controller).popover_controller;
    if existing != 0 && rt.popovers.contains_key(&PopoverId(existing as u32)) {
        return existing;
    }
    let id = PopoverId(rt.alloc_id());
    let mut popover = UIPopoverPresentationController::new(id);
    popover.presented_controller = Some(controller);
    rt.popovers.insert(id, popover);
    rt.wave2.popover_ext.insert(id, PopoverExt::default());
    rt.controller_ext_mut(controller).popover_controller = id.0 as u64;
    id.0 as u64
}

/// The controller's sheet presentation controller.
fn sheet_for(rt: &mut UIKitRuntime, controller: ControllerId) -> u64 {
    if let Some((handle, _)) = rt.wave2.sheets.iter().find(|(_, s)| s.owner == Some(controller)) {
        return *handle;
    }
    let handle = rt.alloc_aux("UISheetPresentationController");
    rt.wave2.sheets.insert(
        handle,
        SheetState {
            owner: Some(controller),
            ..Default::default()
        },
    );
    handle
}

/// showViewController:sender: routing: push onto the
/// navigation controller when there is one, else present.
pub fn show_controller(rt: &mut UIKitRuntime, controller: ControllerId, target: ControllerId, detail: bool) -> Result<(), UIKitError> {
    if detail {
        if let Some(split) = ancestor_split_controller(rt, controller) {
            return split_show_detail(rt, split, target);
        }
    }
    if let Some(nav) = ancestor_nav_controller(rt, controller) {
        return nav_push(rt, nav, target, true);
    }
    if let Some(split) = ancestor_split_controller(rt, controller) {
        return split_show_detail(rt, split, target);
    }
    present_controller(rt, controller, target, true)
}

/// transitionFromViewController:toViewController:duration:
pub fn transition_controllers(rt: &mut UIKitRuntime, controller: ControllerId, from: ControllerId, to: ControllerId) -> Result<(), UIKitError> {
    let Some(parent_view) = ensure_view(rt, controller) else {
        return Ok(());
    };
    disappear(rt, from, true);
    if let Some(view) = controller_view(rt, from) {
        let _ = rt.remove_view_from_superview(view);
    }
    if let Some(view) = ensure_view(rt, to) {
        let bounds = view_frame(rt, parent_view);
        set_view_frame(rt, view, CGRect::new(0.0, 0.0, bounds.size.width, bounds.size.height));
        add_subview(rt, parent_view, view);
    }
    appear(rt, to, true);
    Ok(())
}

// ---------------------------------------------------------------
// Setup
// ---------------------------------------------------------------

/// Specialized state for a freshly allocated controller.
pub fn setup_controller(rt: &mut UIKitRuntime, id: ControllerId, class_name: &str) {
    rt.wave2.controller_ext.entry(id).or_insert_with(ControllerExt::default);
    let Some(view) = controller_view(rt, id) else {
        return;
    };
    if rt.class_inherits(class_name, "UINavigationController") {
        rt.nav_controllers
            .entry(NavigationControllerId(id.0))
            .or_insert(UINavigationController {
                id: NavigationControllerId(id.0),
                stack: Vec::new(),
            });
        let nav_bar = new_view(rt, "UINavigationBar");
        rt.nav_bars.insert(nav_bar, UINavigationBar::new(nav_bar));
        rt.wave2.nav_bar_ext.insert(nav_bar, NavBarExt::default());
        let toolbar = new_view(rt, "UIToolbar");
        rt.toolbars.insert(toolbar, UIToolbar::new(toolbar, Vec::new()));
        rt.wave2.toolbar_ext.insert(toolbar, ToolbarExt::default());
        add_subview(rt, view, nav_bar);
        add_subview(rt, view, toolbar);
        if let Some(v) = rt.views.get_mut(&toolbar) {
            v.hidden = true;
        }
        rt.wave2.nav_ext.insert(
            NavigationControllerId(id.0),
            NavExt {
                nav_bar: Some(nav_bar),
                toolbar: Some(toolbar),
                container: Some(view),
                toolbar_hidden: true,
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UITabBarController") {
        rt.tab_controllers
            .entry(TabBarControllerId(id.0))
            .or_insert(UITabBarController {
                id: TabBarControllerId(id.0),
                controllers: Vec::new(),
                selected_index: 0,
                tab_items: Vec::new(),
            });
        let tab_bar = new_view(rt, "UITabBar");
        rt.tab_bars.insert(tab_bar, UITabBar::new(tab_bar, Vec::new()));
        rt.wave2.tab_bar_ext.insert(tab_bar, TabBarExt::default());
        add_subview(rt, view, tab_bar);
        rt.wave2.tab_ext.insert(
            TabBarControllerId(id.0),
            TabExt {
                tab_bar: Some(tab_bar),
                container: Some(view),
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UISplitViewController") {
        rt.split_controllers
            .entry(SplitViewControllerId(id.0))
            .or_insert_with(|| UISplitViewController::new(SplitViewControllerId(id.0), None, None));
        rt.wave2.split_ext.insert(
            SplitViewControllerId(id.0),
            SplitExt {
                container: Some(view),
                presents_with_gesture: true,
                primary_column_width_fraction: 0.38,
                minimum_primary_column_width: 240.0,
                maximum_primary_column_width: 480.0,
                supplementary_column_width_fraction: 0.38,
                minimum_supplementary_column_width: 240.0,
                maximum_supplementary_column_width: 480.0,
                shows_secondary_only_button: true,
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UIPageViewController") {
        rt.page_controllers
            .entry(PageViewControllerId(id.0))
            .or_insert_with(|| {
                UIPageViewController::new(
                    PageViewControllerId(id.0),
                    Vec::new(),
                    PageTransitionStyle::Scroll,
                    PageNavigationOrientation::Horizontal,
                )
            });
        rt.wave2.page_controller_ext.insert(
            PageViewControllerId(id.0),
            PageControllerExt {
                container: Some(view),
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UIAlertController") {
        rt.alerts.entry(AlertId(id.0)).or_insert(UIAlertController {
            id: AlertId(id.0),
            title: String::new(),
            message: String::new(),
            style: AlertStyle::Alert,
            actions: Vec::new(),
            presented: false,
            chosen: None,
        });
        rt.wave2.alert_ext.insert(AlertId(id.0), AlertExt::default());
    }
    if rt.class_inherits(class_name, "UISearchController") {
        rt.search_controllers
            .entry(SearchControllerId(id.0))
            .or_insert(UISearchController {
                id: SearchControllerId(id.0),
                items: Vec::new(),
                search_text: String::new(),
                active: false,
                filtered: Vec::new(),
            });
        let bar = new_view(rt, "UISearchBar");
        rt.setup_view_state(bar, "UISearchBar");
        add_subview(rt, view, bar);
        rt.wave2.search_controller_ext.insert(
            SearchControllerId(id.0),
            SearchControllerExt {
                search_bar: Some(bar),
                obscures_background: true,
                hides_nav_bar: true,
                auto_shows_cancel: true,
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UIActivityViewController") {
        rt.activities
            .entry(ActivityId(id.0))
            .or_insert(UIActivityViewController {
                id: ActivityId(id.0),
                activity_items: Vec::new(),
                presented: false,
                completed: None,
                completed_activity: None,
            });
        rt.wave2.activity_ext.insert(ActivityId(id.0), ActivityExt::default());
    }
    if rt.class_inherits(class_name, "UIDocumentPickerViewController") {
        rt.document_pickers
            .entry(DocumentPickerId(id.0))
            .or_insert(UIDocumentPickerViewController {
                id: DocumentPickerId(id.0),
                presented: false,
                picked: None,
                canned_url: String::new(),
            });
        rt.wave2.doc_picker_ext.insert(DocumentPickerId(id.0), DocPickerExt::default());
    }
    if rt.class_inherits(class_name, "UIImagePickerController") {
        rt.wave2.image_picker_ext.insert(
            id,
            ImagePickerExt {
                media_types: vec!["public.image".to_string()],
                shows_camera_controls: true,
                video_maximum_duration: 600.0,
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UITableViewController") {
        let table = new_view(rt, "UITableView");
        rt.setup_view_state(table, "UITableView");
        if let Some(te) = rt.wave2.table_ext.get_mut(&table) {
            te.data_source = id.0 as u64;
            te.delegate = id.0 as u64;
        }
        if let Some(state) = rt.controllers.get_mut(&id) {
            state.view = Some(table);
        }
    }
    if rt.class_inherits(class_name, "UICollectionViewController") {
        let collection = new_view(rt, "UICollectionView");
        rt.setup_view_state(collection, "UICollectionView");
        if let Some(ce) = rt.wave2.collection_ext.get_mut(&collection) {
            ce.data_source = id.0 as u64;
            ce.delegate = id.0 as u64;
        }
        if let Some(state) = rt.controllers.get_mut(&id) {
            state.view = Some(collection);
        }
    }
}

/// Bar views allocated directly (not through a container).
pub fn setup_view_state(rt: &mut UIKitRuntime, view: ViewId, class_name: &str) {
    if rt.class_inherits(class_name, "UINavigationBar") {
        rt.nav_bars.entry(view).or_insert_with(|| UINavigationBar::new(view));
        rt.wave2.nav_bar_ext.entry(view).or_insert_with(NavBarExt::default);
    }
    if rt.class_inherits(class_name, "UITabBar") {
        rt.tab_bars
            .entry(view)
            .or_insert_with(|| UITabBar::new(view, Vec::new()));
        rt.wave2.tab_bar_ext.entry(view).or_insert_with(TabBarExt::default);
    }
    if rt.class_inherits(class_name, "UIToolbar") {
        rt.toolbars
            .entry(view)
            .or_insert_with(|| UIToolbar::new(view, Vec::new()));
        rt.wave2.toolbar_ext.entry(view).or_insert_with(ToolbarExt::default);
    }
}

/// Materialize Wave 2 bar item handles from lib-model items
/// (lib-created bars carry titles/models, not handles).
fn seed_bar_items_from_lib(rt: &mut UIKitRuntime, view: ViewId) {
    if let Some(lib) = rt.tab_bars.get(&view).cloned() {
        let needs = rt
            .wave2
            .tab_bar_ext
            .get(&view)
            .map(|e| e.item_handles.is_empty())
            .unwrap_or(false);
        if needs && !lib.items.is_empty() {
            let mut handles = Vec::new();
            for item in &lib.items {
                let handle = rt.alloc_aux("UITabBarItem");
                setup_aux_state(rt, handle, "UITabBarItem");
                if let Some(model) = rt.tab_bar_items.get_mut(&handle) {
                    *model = item.clone();
                }
                handles.push(handle);
            }
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&view) {
                ext.item_handles = handles;
            }
        }
    }
    if let Some(lib) = rt.toolbars.get(&view).cloned() {
        let needs = rt
            .wave2
            .toolbar_ext
            .get(&view)
            .map(|e| e.item_handles.is_empty())
            .unwrap_or(false);
        if needs && !lib.items.is_empty() {
            let mut handles = Vec::new();
            for item in &lib.items {
                let handle = rt.alloc_aux("UIBarButtonItem");
                setup_aux_state(rt, handle, "UIBarButtonItem");
                if let Some(model) = rt.bar_button_items.get_mut(&handle) {
                    *model = item.clone();
                }
                handles.push(handle);
            }
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&view) {
                ext.item_handles = handles;
            }
        }
    }
    if let Some(lib) = rt.nav_bars.get(&view).cloned() {
        let needs = rt
            .wave2
            .nav_bar_ext
            .get(&view)
            .map(|e| e.items_stack.is_empty())
            .unwrap_or(false);
        if needs && !lib.items.is_empty() {
            let mut handles = Vec::new();
            for title in &lib.items {
                let handle = rt.alloc_aux("UINavigationItem");
                setup_aux_state(rt, handle, "UINavigationItem");
                if let Some(state) = rt.wave2.nav_items.get_mut(&handle) {
                    state.title = title.clone();
                }
                handles.push(handle);
            }
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&view) {
                ext.items_stack = handles;
            }
        }
    }
}

/// Aux state: appearances, nav items, bar items, alert
/// actions, popovers, sheets, detents.
pub fn setup_aux_state(rt: &mut UIKitRuntime, handle: u64, class_name: &str) {
    let kind = if rt.class_inherits(class_name, "UINavigationBarAppearance") {
        Some(1)
    } else if rt.class_inherits(class_name, "UITabBarAppearance") {
        Some(2)
    } else if rt.class_inherits(class_name, "UIToolbarAppearance") {
        Some(3)
    } else if rt.class_inherits(class_name, "UIBarButtonItemAppearance") {
        Some(4)
    } else if rt.class_inherits(class_name, "UIBarButtonItemStateAppearance") {
        Some(5)
    } else if rt.class_inherits(class_name, "UITabBarItemAppearance") {
        Some(6)
    } else if rt.class_inherits(class_name, "UITabBarItemStateAppearance") {
        Some(7)
    } else if rt.class_inherits(class_name, "UIBarAppearance") {
        Some(0)
    } else {
        None
    };
    if let Some(kind) = kind {
        rt.wave2.appearances.insert(
            handle,
            AppearanceState {
                kind,
                ..Default::default()
            },
        );
    }
    if rt.class_inherits(class_name, "UINavigationItem") {
        rt.wave2.nav_items.entry(handle).or_insert_with(NavItemState::default);
    }
    if rt.class_inherits(class_name, "UIBarItem") {
        rt.bar_button_items.entry(handle).or_insert_with(|| UIBarButtonItem::new(""));
        rt.wave2.bar_item_ext.entry(handle).or_insert_with(BarItemExt::default);
    }
    if rt.class_inherits(class_name, "UITabBarItem") {
        rt.tab_bar_items.entry(handle).or_insert_with(|| UITabBarItem::new(""));
        rt.wave2.tab_item_ext.entry(handle).or_insert_with(TabItemExt::default);
    }
    if rt.class_inherits(class_name, "UIAlertAction") {
        rt.wave2.alert_actions.entry(handle).or_insert_with(AlertActionState::default);
    }
    if rt.class_inherits(class_name, "UISheetPresentationController")
        || rt.class_inherits(class_name, "UIPresentationController")
    {
        rt.wave2.sheets.entry(handle).or_insert_with(SheetState::default);
    }
    if rt.class_inherits(class_name, "UISheetPresentationControllerDetent") {
        rt.wave2.detents.entry(handle).or_insert_with(DetentState::default);
    }
}

// ---------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------

fn nav_top(rt: &UIKitRuntime, nav: NavigationControllerId) -> Option<ControllerId> {
    rt.nav_controllers.get(&nav).and_then(|n| n.top())
}

/// Rebuild the navigation bar's item stack and title from the
/// controller stack.
fn sync_nav_bar(rt: &mut UIKitRuntime, nav: NavigationControllerId) {
    let stack = rt
        .nav_controllers
        .get(&nav)
        .map(|n| n.stack.clone())
        .unwrap_or_default();
    let mut items = Vec::new();
    for cid in &stack {
        items.push(navigation_item_for(rt, *cid));
    }
    let Some(bar) = rt.wave2.nav_ext.get(&nav).and_then(|e| e.nav_bar) else {
        return;
    };
    if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
        ext.items_stack = items.clone();
    }
    let title = stack
        .last()
        .map(|cid| nav_item_title(rt, *cid))
        .unwrap_or_default();
    let back = if stack.len() > 1 {
        let previous = stack[stack.len() - 2];
        let item = rt.controller_ext(previous).nav_item;
        let back_title = rt
            .wave2
            .nav_items
            .get(&item)
            .map(|i| i.back_button_title.clone())
            .unwrap_or_default();
        if back_title.is_empty() {
            Some(nav_item_title(rt, previous))
        } else {
            Some(back_title)
        }
    } else {
        None
    };
    let item_titles: Vec<String> = stack.iter().map(|cid| nav_item_title(rt, *cid)).collect();
    if let Some(bar_state) = rt.nav_bars.get_mut(&bar) {
        bar_state.title = title;
        bar_state.back_button_title = back;
        bar_state.items = item_titles;
    }
}

/// A controller's effective nav title: its nav item title, or
/// its controller title.
/// Live nav bar title and back title for drawing: read from
/// the current stack top so title changes after push (the
/// common viewDidLoad setTitle:) show without a re-sync.
pub fn nav_bar_titles(rt: &UIKitRuntime, bar: ViewId) -> (String, Option<String>) {
    let Some(nav) = rt
        .wave2
        .nav_ext
        .iter()
        .find(|(_, e)| e.nav_bar == Some(bar))
        .map(|(id, _)| *id)
    else {
        return (String::new(), None);
    };
    let stack = rt
        .nav_controllers
        .get(&nav)
        .map(|n| n.stack.clone())
        .unwrap_or_default();
    let title = stack
        .last()
        .map(|cid| nav_item_title(rt, *cid))
        .unwrap_or_default();
    let back = if stack.len() > 1 {
        let previous = stack[stack.len() - 2];
        let item = rt.controller_ext(previous).nav_item;
        let back_title = rt
            .wave2
            .nav_items
            .get(&item)
            .map(|i| i.back_button_title.clone())
            .unwrap_or_default();
        if back_title.is_empty() {
            Some(nav_item_title(rt, previous))
        } else {
            Some(back_title)
        }
    } else {
        None
    };
    (title, back)
}

fn nav_item_title(rt: &UIKitRuntime, cid: ControllerId) -> String {
    let item = rt.controller_ext(cid).nav_item;
    if item != 0 {
        if let Some(state) = rt.wave2.nav_items.get(&item) {
            if !state.title.is_empty() {
                return state.title.clone();
            }
        }
    }
    rt.controller_ext(cid).title
}

/// Attach a controller's view as the nav content.
fn nav_attach_content(rt: &mut UIKitRuntime, nav: NavigationControllerId, cid: ControllerId) {
    let Some(container) = controller_view(rt, ControllerId(nav.0)) else {
        return;
    };
    let Some(view) = ensure_view(rt, cid) else {
        return;
    };
    let _ = rt.insert_subview(container, view, 0);
    if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
        ext.content = Some(view);
    }
}

fn nav_detach_content(rt: &mut UIKitRuntime, nav: NavigationControllerId, cid: ControllerId) {
    if let Some(view) = controller_view(rt, cid) {
        let _ = rt.remove_view_from_superview(view);
    }
    if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
        ext.content = None;
    }
}

/// Push a controller onto a navigation stack.
pub fn nav_push(rt: &mut UIKitRuntime, nav: NavigationControllerId, child: ControllerId, animated: bool) -> Result<(), UIKitError> {
    let nav_cid = ControllerId(nav.0);
    let old_top = nav_top(rt, nav);
    add_child_controller(rt, nav_cid, child)?;
    rt.wave2.pending_events.push(Wave2Event::NavWillShow {
        nav,
        controller: child,
    });
    if let Some(old) = old_top {
        disappear(rt, old, animated);
        nav_detach_content(rt, nav, old);
    }
    if let Some(state) = rt.nav_controllers.get_mut(&nav) {
        state.stack.push(child);
    }
    nav_attach_content(rt, nav, child);
    appear(rt, child, animated);
    sync_nav_bar(rt, nav);
    rt.wave2.pending_events.push(Wave2Event::NavDidShow {
        nav,
        controller: child,
    });
    Ok(())
}

/// Pop the top controller; returns the popped controller.
pub fn nav_pop(rt: &mut UIKitRuntime, nav: NavigationControllerId, animated: bool) -> Option<ControllerId> {
    let stack_len = rt.nav_controllers.get(&nav).map(|n| n.stack.len()).unwrap_or(0);
    if stack_len <= 1 {
        return None;
    }
    let popped = nav_top(rt, nav)?;
    rt.wave2.pending_events.push(Wave2Event::NavWillShow {
        nav,
        controller: rt.nav_controllers.get(&nav).and_then(|n| n.stack.get(n.stack.len() - 2).copied()).unwrap_or(popped),
    });
    disappear(rt, popped, animated);
    nav_detach_content(rt, nav, popped);
    if let Some(state) = rt.nav_controllers.get_mut(&nav) {
        state.stack.pop();
    }
    let _ = remove_from_parent(rt, popped);
    if let Some(new_top) = nav_top(rt, nav) {
        nav_attach_content(rt, nav, new_top);
        appear(rt, new_top, animated);
        rt.wave2.pending_events.push(Wave2Event::NavDidShow {
            nav,
            controller: new_top,
        });
    }
    sync_nav_bar(rt, nav);
    Some(popped)
}

/// Pop to a specific controller in the stack.
pub fn nav_pop_to(rt: &mut UIKitRuntime, nav: NavigationControllerId, target: ControllerId, animated: bool) -> Vec<ControllerId> {
    let stack = rt
        .nav_controllers
        .get(&nav)
        .map(|n| n.stack.clone())
        .unwrap_or_default();
    let Some(index) = stack.iter().position(|c| *c == target) else {
        return Vec::new();
    };
    if index + 1 >= stack.len() {
        return Vec::new();
    }
    let popped: Vec<ControllerId> = stack[index + 1..].to_vec();
    if let Some(top) = stack.last().copied() {
        disappear(rt, top, animated);
        nav_detach_content(rt, nav, top);
    }
    if let Some(state) = rt.nav_controllers.get_mut(&nav) {
        state.stack.truncate(index + 1);
    }
    for cid in &popped {
        let _ = remove_from_parent(rt, *cid);
    }
    nav_attach_content(rt, nav, target);
    appear(rt, target, animated);
    rt.wave2.pending_events.push(Wave2Event::NavDidShow {
        nav,
        controller: target,
    });
    sync_nav_bar(rt, nav);
    popped
}

/// Replace a navigation stack wholesale.
pub fn nav_set_stack(rt: &mut UIKitRuntime, nav: NavigationControllerId, stack: Vec<ControllerId>, animated: bool) {
    let nav_cid = ControllerId(nav.0);
    let old = rt
        .nav_controllers
        .get(&nav)
        .map(|n| n.stack.clone())
        .unwrap_or_default();
    let old_top = old.last().copied();
    let new_top = stack.last().copied();
    if let Some(top) = old_top {
        if Some(top) != new_top {
            disappear(rt, top, animated);
            nav_detach_content(rt, nav, top);
        }
    }
    for cid in &old {
        if !stack.contains(cid) {
            let _ = remove_from_parent(rt, *cid);
        }
    }
    for cid in &stack {
        let _ = add_child_controller(rt, nav_cid, *cid);
    }
    if let Some(state) = rt.nav_controllers.get_mut(&nav) {
        state.stack = stack;
    }
    if let Some(top) = new_top {
        if Some(top) != old_top {
            nav_attach_content(rt, nav, top);
            appear(rt, top, animated);
        }
    }
    sync_nav_bar(rt, nav);
}

// ---------------------------------------------------------------
// Tab bar
// ---------------------------------------------------------------

/// Rebuild tab bar items from the tab controller's children.
fn sync_tab_bar(rt: &mut UIKitRuntime, tab: TabBarControllerId) {
    let controllers = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.controllers.clone())
        .unwrap_or_default();
    let selected = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.selected_index)
        .unwrap_or(0);
    let mut handles = Vec::new();
    let mut items = Vec::new();
    for cid in &controllers {
        let handle = tab_bar_item_for(rt, *cid);
        handles.push(handle);
        let item = rt
            .tab_bar_items
            .get(&handle)
            .cloned()
            .unwrap_or_else(|| UITabBarItem::new(""));
        items.push(item);
    }
    if let Some(state) = rt.tab_controllers.get_mut(&tab) {
        state.tab_items = items.clone();
    }
    let Some(bar) = rt.wave2.tab_ext.get(&tab).and_then(|e| e.tab_bar) else {
        return;
    };
    if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
        ext.item_handles = handles;
    }
    if let Some(bar_state) = rt.tab_bars.get_mut(&bar) {
        bar_state.items = items;
        bar_state.selected_item = if controllers.is_empty() { None } else { Some(selected) };
    }
}

/// Replace a tab controller's children.
pub fn tab_set_controllers(rt: &mut UIKitRuntime, tab: TabBarControllerId, controllers: Vec<ControllerId>, animated: bool) {
    let tab_cid = ControllerId(tab.0);
    let old = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.controllers.clone())
        .unwrap_or_default();
    for cid in &old {
        if !controllers.contains(cid) {
            if is_appeared(rt, *cid) {
                disappear(rt, *cid, animated);
            }
            if let Some(view) = controller_view(rt, *cid) {
                let _ = rt.remove_view_from_superview(view);
            }
            let _ = remove_from_parent(rt, *cid);
        }
    }
    for cid in &controllers {
        let _ = add_child_controller(rt, tab_cid, *cid);
    }
    let selected = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.selected_index.min(controllers.len().saturating_sub(1)))
        .unwrap_or(0);
    if let Some(state) = rt.tab_controllers.get_mut(&tab) {
        state.controllers = controllers.clone();
        state.selected_index = selected;
    }
    sync_tab_bar(rt, tab);
    if let Some(cid) = controllers.get(selected).copied() {
        tab_attach_content(rt, tab, cid);
        if !is_appeared(rt, cid) {
            appear(rt, cid, animated);
        }
    }
}

fn tab_attach_content(rt: &mut UIKitRuntime, tab: TabBarControllerId, cid: ControllerId) {
    let Some(container) = controller_view(rt, ControllerId(tab.0)) else {
        return;
    };
    let Some(view) = ensure_view(rt, cid) else {
        return;
    };
    let _ = rt.insert_subview(container, view, 0);
    if let Some(ext) = rt.wave2.tab_ext.get_mut(&tab) {
        ext.content = Some(view);
    }
}

/// Select a tab by index.
pub fn tab_select(rt: &mut UIKitRuntime, tab: TabBarControllerId, index: usize, animated: bool) {
    let controllers = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.controllers.clone())
        .unwrap_or_default();
    if index >= controllers.len() {
        return;
    }
    let old_index = rt
        .tab_controllers
        .get(&tab)
        .map(|t| t.selected_index)
        .unwrap_or(0);
    if old_index == index {
        // Re-tapping the selected tab pops its nav stack.
        let cid = controllers[index];
        if let Some(nav) = ancestor_nav_controller(rt, cid) {
            if nav.0 == cid.0 {
                let _ = nav_pop_to_root(rt, nav, animated);
            }
        }
        return;
    }
    if let Some(old) = controllers.get(old_index).copied() {
        disappear(rt, old, animated);
        if let Some(view) = controller_view(rt, old) {
            let _ = rt.remove_view_from_superview(view);
        }
    }
    if let Some(state) = rt.tab_controllers.get_mut(&tab) {
        state.selected_index = index;
    }
    let cid = controllers[index];
    tab_attach_content(rt, tab, cid);
    appear(rt, cid, animated);
    sync_tab_bar(rt, tab);
    rt.wave2.pending_events.push(Wave2Event::TabDidSelect {
        tab,
        controller: cid,
    });
}

pub fn nav_pop_to_root(rt: &mut UIKitRuntime, nav: NavigationControllerId, animated: bool) -> Vec<ControllerId> {
    let root = rt
        .nav_controllers
        .get(&nav)
        .and_then(|n| n.stack.first().copied());
    match root {
        Some(root) => nav_pop_to(rt, nav, root, animated),
        None => Vec::new(),
    }
}

// ---------------------------------------------------------------
// Split and page
// ---------------------------------------------------------------

fn split_columns(rt: &UIKitRuntime, split: SplitViewControllerId) -> Vec<ControllerId> {
    let mut out = Vec::new();
    if let Some(state) = rt.split_controllers.get(&split) {
        if let Some(m) = state.master {
            out.push(m);
        }
    }
    if let Some(ext) = rt.wave2.split_ext.get(&split) {
        if let Some(s) = ext.supplementary {
            out.push(s);
        }
    }
    if let Some(state) = rt.split_controllers.get(&split) {
        if let Some(d) = state.detail {
            out.push(d);
        }
    }
    out
}

fn split_attach(rt: &mut UIKitRuntime, split: SplitViewControllerId) {
    let Some(container) = controller_view(rt, ControllerId(split.0)) else {
        return;
    };
    for cid in split_columns(rt, split) {
        if let Some(view) = ensure_view(rt, cid) {
            add_subview(rt, container, view);
        }
    }
}

/// showDetailViewController:sender: on a split controller.
pub fn split_show_detail(rt: &mut UIKitRuntime, split: SplitViewControllerId, target: ControllerId) -> Result<(), UIKitError> {
    let split_cid = ControllerId(split.0);
    let old = rt.split_controllers.get(&split).and_then(|s| s.detail);
    if let Some(old) = old {
        if old != target {
            disappear(rt, old, true);
            if let Some(view) = controller_view(rt, old) {
                let _ = rt.remove_view_from_superview(view);
            }
            let _ = remove_from_parent(rt, old);
        }
    }
    add_child_controller(rt, split_cid, target)?;
    if let Some(state) = rt.split_controllers.get_mut(&split) {
        state.detail = Some(target);
    }
    split_attach(rt, split);
    appear(rt, target, true);
    Ok(())
}

/// The split display mode for a width.
pub fn split_display_mode(rt: &UIKitRuntime, split: SplitViewControllerId, width: f32) -> i64 {
    let ext = rt.wave2.split_ext.get(&split).cloned().unwrap_or_default();
    if width < SPLIT_COLLAPSE_WIDTH as f32 {
        return 1; // secondaryOnly when collapsed
    }
    if ext.preferred_display_mode != 0 {
        return ext.preferred_display_mode;
    }
    if ext.supplementary.is_some() {
        4 // twoBesideSecondary
    } else {
        2 // oneBesideSecondary
    }
}

/// Set a page controller's pages.
pub fn page_set(rt: &mut UIKitRuntime, page: PageViewControllerId, pages: Vec<ControllerId>, animated: bool) {
    let page_cid = ControllerId(page.0);
    let old = rt
        .page_controllers
        .get(&page)
        .map(|p| p.pages.clone())
        .unwrap_or_default();
    for cid in &old {
        if !pages.contains(cid) {
            if is_appeared(rt, *cid) {
                disappear(rt, *cid, animated);
            }
            if let Some(view) = controller_view(rt, *cid) {
                let _ = rt.remove_view_from_superview(view);
            }
            let _ = remove_from_parent(rt, *cid);
        }
    }
    for cid in &pages {
        let _ = add_child_controller(rt, page_cid, *cid);
    }
    if let Some(state) = rt.page_controllers.get_mut(&page) {
        state.pages = pages.clone();
        state.current = 0;
    }
    if let Some(first) = pages.first().copied() {
        if let Some(container) = controller_view(rt, page_cid) {
            if let Some(view) = ensure_view(rt, first) {
                add_subview(rt, container, view);
            }
        }
        appear(rt, first, animated);
    }
    rt.wave2.pending_events.push(Wave2Event::PageDidFinish {
        page,
        completed: true,
    });
}

// ---------------------------------------------------------------
// Presentation
// ---------------------------------------------------------------

/// The topmost controller in a presentation chain.
fn topmost_presenting(rt: &UIKitRuntime, start: ControllerId) -> ControllerId {
    let mut current = start;
    for _ in 0..128 {
        match rt.controller_ext(current).presented {
            Some(next) => current = next,
            None => break,
        }
    }
    current
}

/// Frame for a presented controller's view inside the window.
fn presented_frame(rt: &UIKitRuntime, presented: ControllerId, window: CGRect) -> CGRect {
    let style = rt.controller_ext(presented).modal_style;
    let (w, h) = (window.size.width, window.size.height);
    match style {
        7 => popover_frame(rt, presented, window),
        1 | 2 => {
            // pageSheet / formSheet: bottom sheet.
            let detent_height = sheet_detent_height(rt, presented, h);
            let width = if style == 2 && w > 600.0 { 540.0 } else { w };
            let height = detent_height.min(h - 40.0).max(200.0);
            CGRect::new((w - width) / 2.0, h - height, width, height)
        }
        _ => CGRect::new(0.0, 0.0, w, h),
    }
}

fn sheet_detent_height(rt: &UIKitRuntime, presented: ControllerId, window_height: f32) -> f32 {
    let Some((_, sheet)) = rt.wave2.sheets.iter().find(|(_, s)| s.owner == Some(presented)) else {
        return window_height - 60.0;
    };
    let detent = if sheet.selected_detent != 0 {
        sheet.selected_detent
    } else {
        sheet.detents.first().copied().unwrap_or(0)
    };
    match rt.wave2.detents.get(&detent) {
        Some(d) if d.kind == 0 => window_height * 0.5,
        Some(d) if d.kind == 2 && d.height > 0.0 => d.height,
        Some(d) if d.kind == 3 && d.fraction > 0.0 => window_height * d.fraction,
        _ => window_height - 60.0,
    }
}

fn popover_frame(rt: &UIKitRuntime, presented: ControllerId, window: CGRect) -> CGRect {
    let popover_id = PopoverId(rt.controller_ext(presented).popover_controller as u32);
    let preferred = rt.controller_ext(presented).preferred_content_size;
    let width = if preferred.0 > 0.0 { preferred.0 } else { 320.0 };
    let height = if preferred.1 > 0.0 { preferred.1 } else { 480.0 };
    let source = rt
        .popovers
        .get(&popover_id)
        .map(|p| p.source_rect)
        .unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
    let source_view = rt.popovers.get(&popover_id).and_then(|p| p.source_view);
    let anchor = match source_view {
        Some(view) => {
            let origin = rt.point_to_window(view, source.origin);
            CGRect::new(origin.x, origin.y, source.size.width, source.size.height)
        }
        None => source,
    };
    let mut x = anchor.origin.x + anchor.size.width / 2.0 - width / 2.0;
    x = x.clamp(8.0, (window.size.width - width - 8.0).max(8.0));
    let below = anchor.origin.y + anchor.size.height + 8.0;
    let y = if below + height <= window.size.height - 8.0 {
        below
    } else {
        (anchor.origin.y - height - 8.0).max(8.0)
    };
    CGRect::new(x, y, width, height.min(window.size.height - 16.0))
}

/// Present a controller from another.
pub fn present_controller(rt: &mut UIKitRuntime, presenter: ControllerId, presented: ControllerId, animated: bool) -> Result<(), UIKitError> {
    let presenter = topmost_presenting(rt, presenter);
    if presenter == presented {
        return Ok(());
    }
    if rt.controller_ext(presented).presenting.is_some() {
        return Ok(());
    }
    let _ = load_controller_view(rt, presented);
    rt.controller_ext_mut(presented).presenting = Some(presenter);
    rt.controller_ext_mut(presented).being_presented = true;
    rt.controller_ext_mut(presenter).presented = Some(presented);
    let style = rt.controller_ext(presented).modal_style;
    let is_alert = is_kind(rt, presented, "UIAlertController");
    let is_activity = is_kind(rt, presented, "UIActivityViewController");
    let is_doc_picker = is_kind(rt, presented, "UIDocumentPickerViewController");
    let is_image_picker = is_kind(rt, presented, "UIImagePickerController");
    if is_alert {
        build_alert_card(rt, presented);
        if let Some(alert) = rt.alerts.get_mut(&AlertId(presented.0)) {
            alert.presented = true;
        }
        if let Some(ext) = rt.wave2.alert_ext.get_mut(&AlertId(presented.0)) {
            ext.presenting = Some(presenter);
        }
    }
    if is_activity {
        build_activity_card(rt, presented);
        if let Some(activity) = rt.activities.get_mut(&ActivityId(presented.0)) {
            activity.presented = true;
        }
    }
    if is_doc_picker {
        build_picker_card(rt, presented, false);
        if let Some(picker) = rt.document_pickers.get_mut(&DocumentPickerId(presented.0)) {
            picker.presented = true;
        }
    }
    if is_image_picker {
        build_picker_card(rt, presented, true);
    }
    if style == 7 {
        let popover = popover_for(rt, presented);
        if let Some(state) = rt.popovers.get_mut(&PopoverId(popover as u32)) {
            state.presented = true;
            state.presented_controller = Some(presented);
        }
    }
    // Attach to the window (or the presenter's view).
    let window = window_frame(rt, presenter);
    let frame = if is_alert || is_activity || is_doc_picker || is_image_picker {
        CGRect::new(0.0, 0.0, window.size.width, window.size.height)
    } else {
        presented_frame(rt, presented, window)
    };
    if let Some(view) = controller_view(rt, presented) {
        set_view_frame(rt, view, frame);
        if style == 1 || style == 2 || style == 7 {
            if let Some(v) = rt.views.get_mut(&view) {
                v.layer.corner_radius = 12.0;
            }
        }
        match window_view_for(rt, presenter) {
            Some(wv) => add_subview(rt, wv, view),
            None => {
                if let Some(pv) = controller_view(rt, presenter) {
                    add_subview(rt, pv, view);
                }
            }
        }
    }
    if style == 0 {
        disappear(rt, presenter, animated);
    }
    appear(rt, presented, animated);
    rt.controller_ext_mut(presented).being_presented = false;
    Ok(())
}

/// Dismiss a presented controller (or the one it presents).
pub fn dismiss_controller(rt: &mut UIKitRuntime, controller: ControllerId, animated: bool) -> Result<(), UIKitError> {
    let presented = if let Some(p) = rt.controller_ext(controller).presented {
        p
    } else if rt.controller_ext(controller).presenting.is_some() {
        controller
    } else {
        return Ok(());
    };
    let presenter = rt.controller_ext(presented).presenting;
    let style = rt.controller_ext(presented).modal_style;
    rt.controller_ext_mut(presented).being_dismissed = true;
    disappear(rt, presented, animated);
    if let Some(view) = controller_view(rt, presented) {
        let _ = rt.remove_view_from_superview(view);
    }
    if let Some(alert) = rt.alerts.get_mut(&AlertId(presented.0)) {
        alert.presented = false;
    }
    if let Some(activity) = rt.activities.get_mut(&ActivityId(presented.0)) {
        activity.presented = false;
    }
    if let Some(picker) = rt.document_pickers.get_mut(&DocumentPickerId(presented.0)) {
        picker.presented = false;
    }
    let popover = rt.controller_ext(presented).popover_controller;
    if popover != 0 {
        if let Some(state) = rt.popovers.get_mut(&PopoverId(popover as u32)) {
            state.presented = false;
        }
        rt.wave2.pending_events.push(Wave2Event::PopoverDismissed {
            popover: PopoverId(popover as u32),
        });
    }
    if let Some(presenter) = presenter {
        rt.controller_ext_mut(presenter).presented = None;
        if style == 0 && !is_appeared(rt, presenter) {
            appear(rt, presenter, animated);
        }
    }
    rt.controller_ext_mut(presented).presenting = None;
    rt.controller_ext_mut(presented).being_dismissed = false;
    Ok(())
}

// ---------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------

/// Build (or rebuild) an alert's card: dim, card, labels,
/// action buttons registered for touch.
fn build_alert_card(rt: &mut UIKitRuntime, alert_cid: ControllerId) {
    let alert_id = AlertId(alert_cid.0);
    let Some(view) = controller_view(rt, alert_cid) else {
        return;
    };
    let (title, message, style, actions) = {
        let Some(alert) = rt.alerts.get(&alert_id) else {
            return;
        };
        (
            alert.title.clone(),
            alert.message.clone(),
            alert.style,
            alert.actions.clone(),
        )
    };
    let action_handles = rt
        .wave2
        .alert_ext
        .get(&alert_id)
        .map(|e| e.action_handles.clone())
        .unwrap_or_default();
    // Clear previous card children.
    let old_children = rt
        .views
        .get(&view)
        .map(|v| v.subviews.clone())
        .unwrap_or_default();
    for child in old_children {
        let _ = rt.remove_view_from_superview(child);
    }
    rt.wave2.alert_buttons.retain(|_, (a, _)| *a != alert_id);
    let dim = new_view(rt, "UIView");
    set_view_background(rt, dim, Some(CGColor::new(0.0, 0.0, 0.0, 0.4)));
    add_subview(rt, view, dim);
    let card = new_view(rt, "UIView");
    set_view_background(rt, card, Some(CGColor::new(0.97, 0.97, 0.98, 1.0)));
    if let Some(v) = rt.views.get_mut(&card) {
        v.layer.corner_radius = 14.0;
    }
    add_subview(rt, view, card);
    let make_label = |rt: &mut UIKitRuntime, text: &str, size: f32, weight: f32, color: CGColor| -> ViewId {
        let label = new_view(rt, "UILabel");
        rt.setup_view_state(label, "UILabel");
        if let Some(state) = rt.labels.get_mut(&label) {
            state.text = text.to_string();
            state.font = CGFont::styled(".SFUI-Regular", size, weight, false, false, false);
            state.text_color = color;
            state.number_of_lines = 0;
            state.text_alignment = 1;
        }
        add_subview(rt, card, label);
        label
    };
    if !title.is_empty() {
        make_label(rt, &title, 17.0, 0.6, CGColor::black());
    }
    if !message.is_empty() {
        make_label(rt, &message, 13.0, 0.0, CGColor::new(0.25, 0.25, 0.27, 1.0));
    }
    // Text fields (alert style only).
    let text_fields = rt
        .wave2
        .alert_ext
        .get(&alert_id)
        .map(|e| e.text_fields.clone())
        .unwrap_or_default();
    for field in &text_fields {
        add_subview(rt, card, *field);
    }
    // Action buttons: cancel last in action sheets, first in
    // alerts with two actions side by side (layout decides).
    let mut ordered: Vec<(u64, String, i64)> = Vec::new();
    for (index, handle) in action_handles.iter().enumerate() {
        let (text, action_style) = match rt.wave2.alert_actions.get(handle) {
            Some(a) => (a.title.clone(), a.style),
            None => (
                actions.get(index).map(|a| a.title.clone()).unwrap_or_default(),
                0,
            ),
        };
        ordered.push((*handle, text, action_style));
    }
    if style == AlertStyle::ActionSheet {
        ordered.sort_by_key(|(_, _, s)| i64::from(*s == 2));
    }
    for (handle, text, action_style) in &ordered {
        let button = new_view(rt, "UIButton");
        rt.setup_view_state(button, "UIButton");
        if let Some(state) = rt.buttons.get_mut(&button) {
            state.title = text.clone();
            state.title_color = if *action_style == 1 {
                CGColor::new(1.0, 0.23, 0.19, 1.0)
            } else {
                CGColor::new(0.0, 0.48, 1.0, 1.0)
            };
        }
        if let Some(be) = rt.wave2.button_ext.get_mut(&button) {
            be.titles.insert(0, text.clone());
        }
        let enabled = rt
            .wave2
            .alert_actions
            .get(handle)
            .map(|a| a.enabled)
            .unwrap_or(true);
        if let Some(state) = rt.buttons.get_mut(&button) {
            state.enabled = enabled;
        }
        add_subview(rt, card, button);
        rt.wave2.alert_buttons.insert(button, (alert_id, *handle));
    }
    if let Some(ext) = rt.wave2.alert_ext.get_mut(&alert_id) {
        ext.card_view = Some(card);
        ext.dim_view = Some(dim);
    }
    set_view_background(rt, view, Some(CGColor::clear()));
}

/// Choose an alert action: record, dismiss, queue the handler.
pub fn choose_alert_action(rt: &mut UIKitRuntime, alert_cid: ControllerId, action: u64) {
    let alert_id = AlertId(alert_cid.0);
    let title = rt
        .wave2
        .alert_actions
        .get(&action)
        .map(|a| a.title.clone())
        .unwrap_or_default();
    if let Some(alert) = rt.alerts.get_mut(&alert_id) {
        alert.chosen = Some(title);
    }
    rt.wave2.pending_events.push(Wave2Event::AlertActionChosen {
        alert: alert_id,
        action,
    });
    let _ = dismiss_controller(rt, alert_cid, true);
}

/// Alert card geometry: (card frame, [(child, frame)...]).
fn alert_layout(rt: &UIKitRuntime, alert_cid: ControllerId, frame: CGRect) -> Vec<(ViewId, CGRect)> {
    let alert_id = AlertId(alert_cid.0);
    let Some(ext) = rt.wave2.alert_ext.get(&alert_id) else {
        return Vec::new();
    };
    let (Some(card), Some(dim)) = (ext.card_view, ext.dim_view) else {
        return Vec::new();
    };
    let style = rt
        .alerts
        .get(&alert_id)
        .map(|a| a.style)
        .unwrap_or(AlertStyle::Alert);
    let (w, h) = (frame.size.width, frame.size.height);
    let (ox, oy) = (frame.origin.x, frame.origin.y);
    let mut out = vec![(dim, CGRect::new(ox, oy, w, h))];
    let children = rt
        .views
        .get(&card)
        .map(|v| v.subviews.clone())
        .unwrap_or_default();
    let card_width = if style == AlertStyle::ActionSheet {
        w - 16.0
    } else {
        270.0f32.min(w - 32.0)
    };
    let inner_width = card_width - 32.0;
    let mut y = 16.0f32;
    let mut child_frames: Vec<(ViewId, CGRect)> = Vec::new();
    let buttons: Vec<ViewId> = children
        .iter()
        .copied()
        .filter(|c| rt.wave2.alert_buttons.contains_key(c))
        .collect();
    let button_height = if style == AlertStyle::ActionSheet { 56.0 } else { 44.0 };
    for child in &children {
        if buttons.contains(child) {
            continue;
        }
        let height = if let Some(label) = rt.labels.get(child) {
            let lines = text::wrap_text(&label.text, &label.font, inner_width);
            lines.len() as f32 * label.font.line_height()
        } else {
            30.0
        };
        child_frames.push((
            *child,
            CGRect::new(ox + (w - card_width) / 2.0 + 16.0, oy + y, inner_width, height),
        ));
        y += height + 8.0;
    }
    y += 8.0;
    let side_by_side = style == AlertStyle::Alert && buttons.len() == 2;
    if side_by_side {
        let half = card_width / 2.0;
        for (index, button) in buttons.iter().enumerate() {
            child_frames.push((
                *button,
                CGRect::new(ox + (w - card_width) / 2.0 + half * index as f32, oy + y, half, button_height),
            ));
        }
        y += button_height;
    } else {
        for (index, button) in buttons.iter().enumerate() {
            let is_cancel = rt
                .wave2
                .alert_buttons
                .get(button)
                .and_then(|(_, a)| rt.wave2.alert_actions.get(a))
                .map(|a| a.style == 2)
                .unwrap_or(false);
            if is_cancel && style == AlertStyle::ActionSheet && index > 0 {
                y += 8.0;
            }
            child_frames.push((
                *button,
                CGRect::new(ox + (w - card_width) / 2.0, oy + y, card_width, button_height),
            ));
            y += button_height;
        }
    }
    let card_height = y;
    let card_y = if style == AlertStyle::ActionSheet {
        oy + h - card_height - 8.0
    } else {
        oy + (h - card_height) / 2.0
    };
    // Shift children to the card's final origin.
    let dy = card_y - oy;
    out.push((
        card,
        CGRect::new(ox + (w - card_width) / 2.0, card_y, card_width, card_height),
    ));
    for (child, f) in child_frames {
        out.push((child, CGRect::new(f.origin.x, f.origin.y + dy, f.size.width, f.size.height)));
    }
    out
}

// ---------------------------------------------------------------
// Activity and picker cards
// ---------------------------------------------------------------

fn build_activity_card(rt: &mut UIKitRuntime, cid: ControllerId) {
    let Some(view) = controller_view(rt, cid) else {
        return;
    };
    let old_children = rt
        .views
        .get(&view)
        .map(|v| v.subviews.clone())
        .unwrap_or_default();
    for child in old_children {
        let _ = rt.remove_view_from_superview(child);
    }
    let dim = new_view(rt, "UIView");
    set_view_background(rt, dim, Some(CGColor::new(0.0, 0.0, 0.0, 0.4)));
    add_subview(rt, view, dim);
    let card = new_view(rt, "UIView");
    set_view_background(rt, card, Some(CGColor::new(0.97, 0.97, 0.98, 1.0)));
    if let Some(v) = rt.views.get_mut(&card) {
        v.layer.corner_radius = 14.0;
    }
    add_subview(rt, view, card);
    let activities = rt
        .wave2
        .activity_ext
        .get(&ActivityId(cid.0))
        .map(|e| e.activities.clone())
        .unwrap_or_default();
    let mut titles: Vec<String> = activities
        .iter()
        .map(|a| {
            rt.wave2
                .menu_elements
                .get(&a.id)
                .map(|m| m.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Activity".to_string())
        })
        .collect();
    if titles.is_empty() {
        titles = vec!["Copy".to_string(), "Save to Files".to_string()];
    }
    titles.push("Cancel".to_string());
    for title in &titles {
        let button = new_view(rt, "UIButton");
        rt.setup_view_state(button, "UIButton");
        if let Some(state) = rt.buttons.get_mut(&button) {
            state.title = title.clone();
            state.title_color = CGColor::new(0.0, 0.48, 1.0, 1.0);
        }
        if let Some(be) = rt.wave2.button_ext.get_mut(&button) {
            be.titles.insert(0, title.clone());
        }
        add_subview(rt, card, button);
    }
    set_view_background(rt, view, Some(CGColor::clear()));
}

/// Finish an activity sheet with the chosen activity type.
pub fn finish_activity(rt: &mut UIKitRuntime, cid: ControllerId, activity_type: &str) {
    if let Some(activity) = rt.activities.get_mut(&ActivityId(cid.0)) {
        activity.completed = Some(!activity_type.is_empty());
        activity.completed_activity = if activity_type.is_empty() {
            None
        } else {
            Some(activity_type.to_string())
        };
    }
    rt.wave2.pending_events.push(Wave2Event::ActivityFinished {
        controller: cid,
        activity_type: activity_type.to_string(),
    });
    let _ = dismiss_controller(rt, cid, true);
}

/// A simple file-list card for document/image pickers: rows
/// are real bundle files; choosing one delivers the pick.
fn build_picker_card(rt: &mut UIKitRuntime, cid: ControllerId, images_only: bool) {
    let Some(view) = controller_view(rt, cid) else {
        return;
    };
    let old_children = rt
        .views
        .get(&view)
        .map(|v| v.subviews.clone())
        .unwrap_or_default();
    for child in old_children {
        let _ = rt.remove_view_from_superview(child);
    }
    set_view_background(rt, view, Some(CGColor::white()));
    let title = new_view(rt, "UILabel");
    rt.setup_view_state(title, "UILabel");
    if let Some(state) = rt.labels.get_mut(&title) {
        state.text = if images_only { "Photos".to_string() } else { "Browse".to_string() };
        state.font = CGFont::styled(".SFUI-Regular", 20.0, 0.7, false, false, false);
        state.text_alignment = 1;
    }
    add_subview(rt, view, title);
    let cancel = new_view(rt, "UIButton");
    rt.setup_view_state(cancel, "UIButton");
    if let Some(state) = rt.buttons.get_mut(&cancel) {
        state.title = "Cancel".to_string();
        state.title_color = CGColor::new(0.0, 0.48, 1.0, 1.0);
    }
    if let Some(be) = rt.wave2.button_ext.get_mut(&cancel) {
        be.titles.insert(0, "Cancel".to_string());
    }
    add_subview(rt, view, cancel);
    let mut names: Vec<String> = rt
        .wave2
        .bundle_files
        .keys()
        .filter(|name| {
            if images_only {
                let lower = name.to_lowercase();
                lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")
            } else {
                !name.contains('/')
            }
        })
        .cloned()
        .collect();
    names.sort();
    for name in names.iter().take(30) {
        let button = new_view(rt, "UIButton");
        rt.setup_view_state(button, "UIButton");
        if let Some(state) = rt.buttons.get_mut(&button) {
            state.title = name.clone();
            state.title_color = CGColor::black();
        }
        if let Some(be) = rt.wave2.button_ext.get_mut(&button) {
            be.titles.insert(0, name.clone());
        }
        add_subview(rt, view, button);
    }
}

/// Deliver a picker choice (bundle file name) or a cancel.
pub fn picker_choose(rt: &mut UIKitRuntime, cid: ControllerId, name: Option<&str>) {
    if is_kind(rt, cid, "UIDocumentPickerViewController") {
        match name {
            Some(name) => {
                let url = format!("file:///private/var/mobile/Containers/Data/Application/Documents/{name}");
                if let Some(picker) = rt.document_pickers.get_mut(&DocumentPickerId(cid.0)) {
                    picker.picked = Some(url.clone());
                }
                rt.wave2.pending_events.push(Wave2Event::DocumentPicked {
                    picker: DocumentPickerId(cid.0),
                    url,
                });
            }
            None => {
                rt.wave2.pending_events.push(Wave2Event::DocumentPickerCancelled {
                    picker: DocumentPickerId(cid.0),
                });
            }
        }
    } else if is_kind(rt, cid, "UIImagePickerController") {
        match name {
            Some(name) => {
                let image = rt.image_named(name).unwrap_or(0);
                if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                    ext.picked_image = image;
                }
                rt.wave2.pending_events.push(Wave2Event::ImagePicked { picker: cid });
            }
            None => {
                rt.wave2.pending_events.push(Wave2Event::ImagePickerCancelled { picker: cid });
            }
        }
    }
    let _ = dismiss_controller(rt, cid, true);
}

// ---------------------------------------------------------------
// Bar layout and appearance
// ---------------------------------------------------------------

/// Navigation bar height for a bar view (status bar included
/// when the bar sits at the top of a window).
pub fn nav_bar_height(rt: &UIKitRuntime, bar: ViewId) -> f32 {
    let large = rt
        .nav_bars
        .get(&bar)
        .map(|b| b.prefers_large_titles)
        .unwrap_or(false);
    if large {
        47.0 + 96.0
    } else {
        47.0 + 44.0
    }
}

pub fn tab_bar_height() -> f32 {
    49.0 + 34.0
}

pub fn toolbar_height() -> f32 {
    49.0 + 34.0
}

/// Bar item display title (system items get their titles).
pub fn bar_item_title(rt: &UIKitRuntime, handle: u64) -> String {
    let Some(item) = rt.bar_button_items.get(&handle) else {
        return String::new();
    };
    if !item.title.is_empty() {
        return item.title.clone();
    }
    match item.system_item {
        Some(0) => "Done",
        Some(1) => "Cancel",
        Some(2) => "Edit",
        Some(3) => "Save",
        Some(4) => "Add",
        Some(7) => "Compose",
        Some(8) => "Reply",
        Some(9) => "Action",
        Some(12) => "Search",
        Some(13) => "Refresh",
        Some(15) => "Camera",
        Some(16) => "Trash",
        Some(17) => "Play",
        Some(18) => "Pause",
        Some(19) => "Rewind",
        Some(20) => "Fast Forward",
        Some(21) => "Undo",
        Some(22) => "Redo",
        Some(23) => "Page Curl",
        _ => "",
    }
    .to_string()
}

fn bar_item_width(rt: &UIKitRuntime, handle: u64) -> f32 {
    let Some(item) = rt.bar_button_items.get(&handle) else {
        return 0.0;
    };
    if item.width > 0.0 {
        return item.width as f32;
    }
    let ext = rt.wave2.bar_item_ext.get(&handle);
    if let Some(ext) = ext {
        if let Some(custom) = ext.custom_view {
            let f = view_frame(rt, custom);
            if f.size.width > 0.0 {
                return f.size.width;
            }
        }
        if ext.image != 0 && rt.wave2.images.contains_key(&ext.image) {
            return controls::image_point_size(rt, ext.image).width + 16.0;
        }
    }
    let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
    font.measure_text(&bar_item_title(rt, handle)) + 16.0
}

/// Navigation bar content layout: (title rect, back rect,
/// [(item handle, rect)...]) in window coordinates.
pub fn nav_bar_layout(rt: &UIKitRuntime, bar: ViewId, frame: CGRect) -> (CGRect, Option<CGRect>, Vec<(u64, CGRect)>) {
    let (ox, oy) = (frame.origin.x, frame.origin.y);
    let (w, h) = (frame.size.width, frame.size.height);
    let content_y = oy + (h - 44.0).max(0.0);
    let ext = rt.wave2.nav_bar_ext.get(&bar).cloned().unwrap_or_default();
    let mut rects: Vec<(u64, CGRect)> = Vec::new();
    let mut left_x = ox + 8.0;
    let mut back_rect = None;
    let top_item = ext.items_stack.last().copied();
    let back_item = ext.items_stack.get(ext.items_stack.len().saturating_sub(2)).copied();
    let hides_back = top_item
        .and_then(|h| rt.wave2.nav_items.get(&h))
        .map(|i| i.hides_back_button)
        .unwrap_or(false);
    if ext.items_stack.len() > 1 && !hides_back {
        let back_title = back_item
            .and_then(|h| rt.wave2.nav_items.get(&h))
            .map(|i| {
                if i.back_button_title.is_empty() {
                    i.title.clone()
                } else {
                    i.back_button_title.clone()
                }
            })
            .unwrap_or_default();
        let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
        let width = (font.measure_text(&back_title) + 24.0).max(44.0);
        back_rect = Some(CGRect::new(left_x, content_y, width, 44.0));
        left_x += width;
    }
    let supplements = top_item
        .and_then(|h| rt.wave2.nav_items.get(&h))
        .map(|i| i.left_supplements_back)
        .unwrap_or(false);
    if back_rect.is_none() || supplements {
        let left_items = top_item
            .and_then(|h| rt.wave2.nav_items.get(&h))
            .map(|i| i.left_items.clone())
            .unwrap_or_default();
        for handle in left_items {
            let width = bar_item_width(rt, handle);
            rects.push((handle, CGRect::new(left_x, content_y, width, 44.0)));
            left_x += width;
        }
    }
    let right_items = top_item
        .and_then(|h| rt.wave2.nav_items.get(&h))
        .map(|i| i.right_items.clone())
        .unwrap_or_default();
    let mut right_x = ox + w - 8.0;
    for handle in right_items.iter().rev() {
        let width = bar_item_width(rt, *handle);
        right_x -= width;
        rects.push((*handle, CGRect::new(right_x, content_y, width, 44.0)));
    }
    let title_rect = CGRect::new(left_x, content_y, (right_x - left_x).max(0.0), 44.0);
    (title_rect, back_rect, rects)
}

/// Tab bar item rects in window coordinates.
pub fn tab_bar_layout(rt: &UIKitRuntime, bar: ViewId, frame: CGRect) -> Vec<(usize, CGRect)> {
    let count = rt
        .wave2
        .tab_bar_ext
        .get(&bar)
        .map(|e| e.item_handles.len())
        .unwrap_or(0);
    if count == 0 {
        return Vec::new();
    }
    let ext = rt.wave2.tab_bar_ext.get(&bar).cloned().unwrap_or_default();
    let (ox, oy) = (frame.origin.x, frame.origin.y);
    let width = if ext.item_width > 0.0 {
        ext.item_width
    } else {
        frame.size.width / count as f32
    };
    let total = width * count as f32;
    let start = ox + (frame.size.width - total) / 2.0;
    (0..count)
        .map(|i| {
            (
                i,
                // Item touch rects span the full bar height
                // (content row plus the home-indicator area).
                CGRect::new(start + width * i as f32, oy, width, frame.size.height),
            )
        })
        .collect()
}

/// Toolbar item rects in window coordinates.
pub fn toolbar_layout(rt: &UIKitRuntime, bar: ViewId, frame: CGRect) -> Vec<(u64, CGRect)> {
    let items = rt
        .wave2
        .toolbar_ext
        .get(&bar)
        .map(|e| e.item_handles.clone())
        .unwrap_or_default();
    let (ox, oy) = (frame.origin.x, frame.origin.y);
    let mut widths: Vec<f32> = Vec::new();
    let mut flexible = 0usize;
    let mut fixed_total = 0.0f32;
    for handle in &items {
        let item = rt.bar_button_items.get(handle);
        let is_flexible = item.map(|i| i.system_item == Some(5)).unwrap_or(false);
        if is_flexible {
            flexible += 1;
            widths.push(0.0);
        } else if item.map(|i| i.system_item == Some(6)).unwrap_or(false) {
            let w = item.map(|i| i.width as f32).unwrap_or(8.0);
            fixed_total += w;
            widths.push(w);
        } else {
            let w = bar_item_width(rt, *handle);
            fixed_total += w;
            widths.push(w);
        }
    }
    let flex_width = if flexible > 0 {
        ((frame.size.width - fixed_total) / flexible as f32).max(0.0)
    } else {
        0.0
    };
    let mut x = ox;
    let mut out = Vec::new();
    for (index, handle) in items.iter().enumerate() {
        let w = if widths[index] == 0.0 { flex_width } else { widths[index] };
        out.push((*handle, CGRect::new(x, oy, w, 44.0)));
        x += w;
    }
    out
}

/// Resolve an appearance's background color for a trait style.
fn appearance_background(rt: &UIKitRuntime, appearance: u64, dark: bool) -> Option<CGColor> {
    let state = rt.wave2.appearances.get(&appearance)?;
    if state.background_effect == 1 {
        return Some(if dark {
            CGColor::new(0.11, 0.11, 0.12, 1.0)
        } else {
            CGColor::new(0.98, 0.98, 0.98, 1.0)
        });
    }
    state.background_color
}

/// Apply a bar's current appearance to its view background.
fn apply_bar_appearance(rt: &mut UIKitRuntime, bar: ViewId) {
    let dark = rt.effective_traits(bar).style == 2;
    let appearance = if let Some(ext) = rt.wave2.nav_bar_ext.get(&bar) {
        if ext.scroll_edge_appearance != 0 {
            ext.scroll_edge_appearance
        } else {
            ext.standard_appearance
        }
    } else if let Some(ext) = rt.wave2.tab_bar_ext.get(&bar) {
        if ext.scroll_edge_appearance != 0 {
            ext.scroll_edge_appearance
        } else {
            ext.standard_appearance
        }
    } else if let Some(ext) = rt.wave2.toolbar_ext.get(&bar) {
        if ext.scroll_edge_appearance != 0 {
            ext.scroll_edge_appearance
        } else {
            ext.standard_appearance
        }
    } else {
        0
    };
    if appearance != 0 {
        if let Some(color) = appearance_background(rt, appearance, dark) {
            set_view_background(rt, bar, Some(color));
            return;
        }
    }
    let bar_tint = if let Some(ext) = rt.wave2.nav_bar_ext.get(&bar) {
        ext.bar_tint_color
    } else if let Some(ext) = rt.wave2.tab_bar_ext.get(&bar) {
        ext.bar_tint_color
    } else if let Some(ext) = rt.wave2.toolbar_ext.get(&bar) {
        ext.bar_tint_color
    } else {
        None
    };
    set_view_background(
        rt,
        bar,
        Some(bar_tint.unwrap_or(if dark {
            CGColor::new(0.11, 0.11, 0.12, 1.0)
        } else {
            CGColor::new(0.98, 0.98, 0.98, 1.0)
        })),
    );
}

// ---------------------------------------------------------------
// Container layout
// ---------------------------------------------------------------

/// Container chrome/content frames. `frame` is the container
/// view's frame in window coordinates; child frames go into
/// `frames` in window coordinates.
pub fn layout_container(rt: &UIKitRuntime, view: ViewId, frame: CGRect, frames: &mut HashMap<ViewId, CGRect>) {
    let Some(cid) = controller_for_view(rt, view) else {
        return;
    };
    let (ox, oy) = (frame.origin.x, frame.origin.y);
    let (w, h) = (frame.size.width, frame.size.height);
    if is_kind(rt, cid, "UIAlertController") {
        for (child, f) in alert_layout(rt, cid, frame) {
            frames.insert(child, f);
        }
        return;
    }
    if is_kind(rt, cid, "UIActivityViewController") {
        let children = rt
            .views
            .get(&view)
            .map(|v| v.subviews.clone())
            .unwrap_or_default();
        if let Some(card) = children.get(1).copied() {
            let buttons = rt
                .views
                .get(&card)
                .map(|v| v.subviews.clone())
                .unwrap_or_default();
            let card_height = buttons.len() as f32 * 56.0 + 16.0;
            frames.insert(
                card,
                CGRect::new(ox + 8.0, oy + h - card_height - 8.0, w - 16.0, card_height),
            );
            for (index, button) in buttons.iter().enumerate() {
                frames.insert(
                    *button,
                    CGRect::new(
                        ox + 8.0,
                        oy + h - card_height - 8.0 + index as f32 * 56.0,
                        w - 16.0,
                        56.0,
                    ),
                );
            }
        }
        if let Some(dim) = children.first().copied() {
            frames.insert(dim, frame);
        }
        return;
    }
    if is_kind(rt, cid, "UIDocumentPickerViewController") || is_kind(rt, cid, "UIImagePickerController") {
        let children = rt
            .views
            .get(&view)
            .map(|v| v.subviews.clone())
            .unwrap_or_default();
        let mut y = oy + 47.0;
        for child in children {
            let is_button = rt.buttons.contains_key(&child);
            let height = if is_button { 44.0 } else { 40.0 };
            frames.insert(child, CGRect::new(ox + 16.0, y, w - 32.0, height));
            y += height + 4.0;
        }
        return;
    }
    if is_kind(rt, cid, "UINavigationController") {
        let nav = NavigationControllerId(cid.0);
        let ext = rt.wave2.nav_ext.get(&nav).cloned().unwrap_or_default();
        let bar_height = if ext.nav_bar_hidden {
            0.0
        } else {
            ext.nav_bar.map(|b| nav_bar_height(rt, b)).unwrap_or(91.0)
        };
        let tool_height = if ext.toolbar_hidden { 0.0 } else { toolbar_height() };
        // Active search controller adds a search bar row.
        let top = nav_top(rt, nav);
        let search = top.and_then(|t| {
            let item = rt.controller_ext(t).nav_item;
            let handle = rt
                .wave2
                .nav_items
                .get(&item)
                .map(|i| i.search_controller)
                .unwrap_or(0);
            if handle != 0 {
                let scid = ControllerId(handle as u32);
                let active = rt
                    .search_controllers
                    .get(&SearchControllerId(handle as u32))
                    .map(|s| s.active)
                    .unwrap_or(false);
                if active {
                    return Some(scid);
                }
            }
            None
        });
        let search_height = if search.is_some() { 52.0 } else { 0.0 };
        if let Some(bar) = ext.nav_bar {
            frames.insert(bar, CGRect::new(ox, oy, w, bar_height));
        }
        if let Some(toolbar) = ext.toolbar {
            frames.insert(
                toolbar,
                CGRect::new(ox, oy + h - tool_height, w, tool_height),
            );
        }
        let content = CGRect::new(
            ox,
            oy + bar_height + search_height,
            w,
            (h - bar_height - search_height - tool_height).max(0.0),
        );
        if let Some(scid) = search {
            if let Some(bar) = rt
                .wave2
                .search_controller_ext
                .get(&SearchControllerId(scid.0))
                .and_then(|e| e.search_bar)
            {
                frames.insert(bar, CGRect::new(ox, oy + bar_height, w, 52.0));
            }
            if let Some(results) = rt
                .wave2
                .search_controller_ext
                .get(&SearchControllerId(scid.0))
                .and_then(|e| e.results_controller)
            {
                if let Some(rv) = controller_view(rt, results) {
                    frames.insert(rv, content);
                }
            }
        }
        if let Some(top) = top {
            if let Some(cv) = controller_view(rt, top) {
                frames.insert(cv, content);
            }
        }
        return;
    }
    if is_kind(rt, cid, "UITabBarController") {
        let tab = TabBarControllerId(cid.0);
        let ext = rt.wave2.tab_ext.get(&tab).cloned().unwrap_or_default();
        let bar_height = tab_bar_height();
        if let Some(bar) = ext.tab_bar {
            frames.insert(bar, CGRect::new(ox, oy + h - bar_height, w, bar_height));
        }
        let selected = rt
            .tab_controllers
            .get(&tab)
            .and_then(|t| t.selected_controller());
        if let Some(selected) = selected {
            if let Some(cv) = controller_view(rt, selected) {
                frames.insert(cv, CGRect::new(ox, oy, w, (h - bar_height).max(0.0)));
            }
        }
        return;
    }
    if is_kind(rt, cid, "UISplitViewController") {
        let split = SplitViewControllerId(cid.0);
        let ext = rt.wave2.split_ext.get(&split).cloned().unwrap_or_default();
        let columns = split_columns(rt, split);
        if columns.is_empty() {
            return;
        }
        if w < SPLIT_COLLAPSE_WIDTH as f32 || columns.len() == 1 {
            let visible = columns.last().copied().unwrap();
            if let Some(cv) = controller_view(rt, visible) {
                frames.insert(cv, frame);
            }
            return;
        }
        let primary_w = if ext.primary_column_width > 0.0 {
            ext.primary_column_width as f32
        } else {
            (ext.primary_column_width_fraction as f32 * w)
                .clamp(ext.minimum_primary_column_width as f32, ext.maximum_primary_column_width as f32)
        };
        let mut x = ox;
        let mut remaining = w;
        for (index, column) in columns.iter().enumerate() {
            let width = if index + 1 == columns.len() {
                remaining
            } else if index == 0 {
                primary_w
            } else {
                let sup_w = if ext.supplementary_column_width > 0.0 {
                    ext.supplementary_column_width as f32
                } else {
                    (ext.supplementary_column_width_fraction as f32 * w).clamp(
                        ext.minimum_supplementary_column_width as f32,
                        ext.maximum_supplementary_column_width as f32,
                    )
                };
                sup_w
            };
            if let Some(cv) = controller_view(rt, *column) {
                frames.insert(cv, CGRect::new(x, oy, width, h));
            }
            x += width;
            remaining -= width;
        }
        return;
    }
    if is_kind(rt, cid, "UIPageViewController") {
        let page = PageViewControllerId(cid.0);
        let current = rt
            .page_controllers
            .get(&page)
            .and_then(|p| p.pages.get(p.current).copied());
        if let Some(current) = current {
            if let Some(cv) = controller_view(rt, current) {
                frames.insert(cv, frame);
            }
        }
        return;
    }
    if is_kind(rt, cid, "UISearchController") {
        let ext = rt
            .wave2
            .search_controller_ext
            .get(&SearchControllerId(cid.0))
            .cloned()
            .unwrap_or_default();
        if let Some(bar) = ext.search_bar {
            frames.insert(bar, CGRect::new(ox, oy + 47.0, w, 52.0));
        }
        if let Some(results) = ext.results_controller {
            if let Some(rv) = controller_view(rt, results) {
                frames.insert(rv, CGRect::new(ox, oy + 99.0, w, (h - 99.0).max(0.0)));
            }
        }
    }
}

// ---------------------------------------------------------------
// Dispatch: controllers
// ---------------------------------------------------------------

fn nav_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let nav = NavigationControllerId(cid.0);
    let result = match selector {
        "initWithRootViewController:" => {
            let root = object_arg(args, 0);
            if let Some(root) = ensure_controller(rt, root) {
                nav_set_stack(rt, nav, vec![root], false);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "initWithNavigationBarClass:toolbarClass:" => {
            let bar_class = class_name_arg(rt, args, 0);
            let tool_class = class_name_arg(rt, args, 1);
            if !bar_class.is_empty() && rt.class_inherits(&bar_class, "UINavigationBar") {
                if let Some(container) = controller_view(rt, cid) {
                    if let Some(old) = rt.wave2.nav_ext.get(&nav).and_then(|e| e.nav_bar) {
                        let _ = rt.remove_view_from_superview(old);
                    }
                    let bar = new_view(rt, &bar_class);
                    rt.setup_view_state(bar, &bar_class);
                    add_subview(rt, container, bar);
                    if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                        ext.nav_bar = Some(bar);
                    }
                }
            }
            if !tool_class.is_empty() && rt.class_inherits(&tool_class, "UIToolbar") {
                if let Some(container) = controller_view(rt, cid) {
                    if let Some(old) = rt.wave2.nav_ext.get(&nav).and_then(|e| e.toolbar) {
                        let _ = rt.remove_view_from_superview(old);
                    }
                    let toolbar = new_view(rt, &tool_class);
                    rt.setup_view_state(toolbar, &tool_class);
                    add_subview(rt, container, toolbar);
                    if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                        ext.toolbar = Some(toolbar);
                    }
                }
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "pushViewController:animated:" => {
            let child = object_arg(args, 0);
            let animated = bool_arg(args, 1);
            if let Some(child) = ensure_controller(rt, child) {
                let _ = nav_push(rt, nav, child, animated);
            }
            DispatchValue::Void
        }
        "popViewControllerAnimated:" => {
            let animated = bool_arg(args, 0);
            match nav_pop(rt, nav, animated) {
                Some(popped) => DispatchValue::Object(popped.0 as u64),
                None => DispatchValue::Object(0),
            }
        }
        "popToRootViewControllerAnimated:" => {
            let animated = bool_arg(args, 0);
            let popped = nav_pop_to_root(rt, nav, animated);
            DispatchValue::Objects(popped.iter().map(|c| c.0 as u64).collect())
        }
        "popToViewController:animated:" => {
            let target = object_arg(args, 0);
            let animated = bool_arg(args, 1);
            let popped = match ensure_controller(rt, target) {
                Some(target) => nav_pop_to(rt, nav, target, animated),
                None => Vec::new(),
            };
            DispatchValue::Objects(popped.iter().map(|c| c.0 as u64).collect())
        }
        "setViewControllers:" | "setViewControllers:animated:" => {
            let list = objects_arg(args, 0);
            let animated = bool_arg(args, 1);
            let stack: Vec<ControllerId> = list
                .iter()
                .filter_map(|o| ensure_controller(rt, *o))
                .collect();
            nav_set_stack(rt, nav, stack, animated);
            DispatchValue::Void
        }
        "viewControllers" => DispatchValue::Objects(
            rt.nav_controllers
                .get(&nav)
                .map(|n| n.stack.iter().map(|c| c.0 as u64).collect())
                .unwrap_or_default(),
        ),
        "topViewController" => DispatchValue::Object(
            nav_top(rt, nav).map(|c| c.0 as u64).unwrap_or(0),
        ),
        "visibleViewController" => {
            let presented = rt.controller_ext(cid).presented;
            DispatchValue::Object(
                presented
                    .or_else(|| nav_top(rt, nav))
                    .map(|c| c.0 as u64)
                    .unwrap_or(0),
            )
        }
        "navigationBar" => DispatchValue::Object(
            rt.wave2
                .nav_ext
                .get(&nav)
                .and_then(|e| e.nav_bar)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "toolbar" => DispatchValue::Object(
            rt.wave2
                .nav_ext
                .get(&nav)
                .and_then(|e| e.toolbar)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "setNavigationBarHidden:" | "setNavigationBarHidden:animated:" => {
            let hidden = bool_arg(args, 0);
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.nav_bar_hidden = hidden;
            }
            if let Some(bar) = rt.wave2.nav_ext.get(&nav).and_then(|e| e.nav_bar) {
                if let Some(v) = rt.views.get_mut(&bar) {
                    v.hidden = hidden;
                }
            }
            DispatchValue::Void
        }
        "isNavigationBarHidden" => dv_int(i64::from(
            rt.wave2.nav_ext.get(&nav).map(|e| e.nav_bar_hidden).unwrap_or(false),
        )),
        "setToolbarHidden:" | "setToolbarHidden:animated:" => {
            let hidden = bool_arg(args, 0);
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.toolbar_hidden = hidden;
            }
            if let Some(toolbar) = rt.wave2.nav_ext.get(&nav).and_then(|e| e.toolbar) {
                if let Some(v) = rt.views.get_mut(&toolbar) {
                    v.hidden = hidden;
                }
            }
            DispatchValue::Void
        }
        "isToolbarHidden" => dv_int(i64::from(
            rt.wave2.nav_ext.get(&nav).map(|e| e.toolbar_hidden).unwrap_or(true),
        )),
        "delegate" => ref_value(
            rt.wave2.nav_ext.get(&nav).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "interactivePopGestureRecognizer" => {
            let existing = rt
                .wave2
                .nav_ext
                .get(&nav)
                .map(|e| e.interactive_pop_gesture)
                .unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let handle = rt.alloc_aux("UIScreenEdgePanGestureRecognizer");
                rt.setup_aux_state(handle, "UIScreenEdgePanGestureRecognizer");
                if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                    ext.interactive_pop_gesture = handle;
                }
                DispatchValue::Object(handle)
            }
        }
        "barHideOnSwipeGestureRecognizer" => {
            let existing = rt
                .wave2
                .nav_ext
                .get(&nav)
                .map(|e| e.bar_hide_on_swipe_gesture)
                .unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let handle = rt.alloc_aux("UIPanGestureRecognizer");
                rt.setup_aux_state(handle, "UIPanGestureRecognizer");
                if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                    ext.bar_hide_on_swipe_gesture = handle;
                }
                DispatchValue::Object(handle)
            }
        }
        "barTapGestureRecognizer" => {
            let existing = rt
                .wave2
                .nav_ext
                .get(&nav)
                .map(|e| e.bar_tap_gesture)
                .unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let handle = rt.alloc_aux("UITapGestureRecognizer");
                rt.setup_aux_state(handle, "UITapGestureRecognizer");
                if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                    ext.bar_tap_gesture = handle;
                }
                DispatchValue::Object(handle)
            }
        }
        "hidesBarsOnSwipe" => dv_int(i64::from(
            rt.wave2.nav_ext.get(&nav).map(|e| e.hides_bars_on_swipe).unwrap_or(false),
        )),
        "setHidesBarsOnSwipe:" => {
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.hides_bars_on_swipe = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "hidesBarsOnTap" => dv_int(i64::from(
            rt.wave2.nav_ext.get(&nav).map(|e| e.hides_bars_on_tap).unwrap_or(false),
        )),
        "setHidesBarsOnTap:" => {
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.hides_bars_on_tap = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "hidesBarsWhenKeyboardAppears" => dv_int(i64::from(
            rt.wave2.nav_ext.get(&nav).map(|e| e.hides_bars_when_keyboard).unwrap_or(false),
        )),
        "setHidesBarsWhenKeyboardAppears:" => {
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.hides_bars_when_keyboard = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "hidesBarsWhenVerticallyCompact" => dv_int(i64::from(
            rt.wave2
                .nav_ext
                .get(&nav)
                .map(|e| e.hides_bars_when_vertically_compact)
                .unwrap_or(false),
        )),
        "setHidesBarsWhenVerticallyCompact:" => {
            if let Some(ext) = rt.wave2.nav_ext.get_mut(&nav) {
                ext.hides_bars_when_vertically_compact = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "viewControllersForUnwindSegueAction:fromViewController:withSender:" => {
            DispatchValue::Objects(
                rt.nav_controllers
                    .get(&nav)
                    .map(|n| n.stack.iter().map(|c| c.0 as u64).collect())
                    .unwrap_or_default(),
            )
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn tab_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let tab = TabBarControllerId(cid.0);
    let result = match selector {
        "setViewControllers:" | "setViewControllers:animated:" => {
            let list = objects_arg(args, 0);
            let animated = bool_arg(args, 1);
            let controllers: Vec<ControllerId> = list
                .iter()
                .filter_map(|o| ensure_controller(rt, *o))
                .collect();
            tab_set_controllers(rt, tab, controllers, animated);
            DispatchValue::Void
        }
        "viewControllers" => DispatchValue::Objects(
            rt.tab_controllers
                .get(&tab)
                .map(|t| t.controllers.iter().map(|c| c.0 as u64).collect())
                .unwrap_or_default(),
        ),
        "selectedIndex" => dv_int(
            rt.tab_controllers
                .get(&tab)
                .map(|t| t.selected_index as i64)
                .unwrap_or(0),
        ),
        "setSelectedIndex:" => {
            let index = int_arg(args, 0);
            if index >= 0 {
                tab_select(rt, tab, index as usize, false);
            }
            DispatchValue::Void
        }
        "selectedViewController" => DispatchValue::Object(
            rt.tab_controllers
                .get(&tab)
                .and_then(|t| t.selected_controller())
                .map(|c| c.0 as u64)
                .unwrap_or(0),
        ),
        "setSelectedViewController:" => {
            let target = object_arg(args, 0);
            if let Some(target) = ensure_controller(rt, target) {
                let index = rt
                    .tab_controllers
                    .get(&tab)
                    .and_then(|t| t.controllers.iter().position(|c| *c == target));
                if let Some(index) = index {
                    tab_select(rt, tab, index, false);
                }
            }
            DispatchValue::Void
        }
        "tabBar" => DispatchValue::Object(
            rt.wave2
                .tab_ext
                .get(&tab)
                .and_then(|e| e.tab_bar)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "delegate" => ref_value(
            rt.wave2.tab_ext.get(&tab).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.tab_ext.get_mut(&tab) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "customizableViewControllers" => DispatchValue::Objects(
            rt.wave2
                .tab_ext
                .get(&tab)
                .map(|e| e.customizable.iter().map(|c| c.0 as u64).collect())
                .unwrap_or_default(),
        ),
        "setCustomizableViewControllers:" => {
            let list = objects_arg(args, 0);
            let controllers: Vec<ControllerId> = list
                .iter()
                .filter_map(|o| ensure_controller(rt, *o))
                .collect();
            if let Some(ext) = rt.wave2.tab_ext.get_mut(&tab) {
                ext.customizable = controllers;
            }
            DispatchValue::Void
        }
        "moreNavigationController" => {
            let existing = rt
                .wave2
                .tab_ext
                .get(&tab)
                .and_then(|e| e.more_nav_controller);
            match existing {
                Some(nav) => DispatchValue::Object(nav.0 as u64),
                None => {
                    let nav = rt.alloc_object("UINavigationController").unwrap_or(0);
                    if let Some(ext) = rt.wave2.tab_ext.get_mut(&tab) {
                        ext.more_nav_controller = Some(ControllerId(nav as u32));
                    }
                    DispatchValue::Object(nav)
                }
            }
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn split_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let split = SplitViewControllerId(cid.0);
    let result = match selector {
        "initWithStyle:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.style = int_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "viewControllers" => DispatchValue::Objects(
            split_columns(rt, split).iter().map(|c| c.0 as u64).collect(),
        ),
        "setViewControllers:" => {
            let list = objects_arg(args, 0);
            let controllers: Vec<ControllerId> = list
                .iter()
                .filter_map(|o| ensure_controller(rt, *o))
                .collect();
            let old = split_columns(rt, split);
            for old_cid in &old {
                if !controllers.contains(old_cid) {
                    if is_appeared(rt, *old_cid) {
                        disappear(rt, *old_cid, false);
                    }
                    if let Some(view) = controller_view(rt, *old_cid) {
                        let _ = rt.remove_view_from_superview(view);
                    }
                    let _ = remove_from_parent(rt, *old_cid);
                }
            }
            for c in &controllers {
                let _ = add_child_controller(rt, cid, *c);
            }
            if let Some(state) = rt.split_controllers.get_mut(&split) {
                state.master = controllers.first().copied();
                state.detail = controllers.last().copied().filter(|_| controllers.len() > 1);
            }
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.supplementary = if controllers.len() > 2 {
                    controllers.get(1).copied()
                } else {
                    None
                };
            }
            split_attach(rt, split);
            for c in &controllers {
                if !is_appeared(rt, *c) {
                    appear(rt, *c, false);
                }
            }
            DispatchValue::Void
        }
        "viewControllerForColumn:" => {
            let column = int_arg(args, 0);
            let columns = split_columns(rt, split);
            let index = match column {
                0 => 0,
                1 => {
                    if columns.len() > 2 {
                        1
                    } else {
                        usize::MAX
                    }
                }
                2 => columns.len().saturating_sub(1),
                _ => usize::MAX,
            };
            DispatchValue::Object(
                columns.get(index).map(|c| c.0 as u64).unwrap_or(0),
            )
        }
        "setViewController:forColumn:" => {
            let target = object_arg(args, 0);
            let column = int_arg(args, 1);
            if let Some(target) = ensure_controller(rt, target) {
                match column {
                    2 => {
                        let _ = split_show_detail(rt, split, target);
                    }
                    1 => {
                        let _ = add_child_controller(rt, cid, target);
                        if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                            ext.supplementary = Some(target);
                        }
                        split_attach(rt, split);
                        appear(rt, target, false);
                    }
                    _ => {
                        let old = rt.split_controllers.get(&split).and_then(|s| s.master);
                        if let Some(old) = old {
                            if old != target {
                                disappear(rt, old, false);
                                if let Some(view) = controller_view(rt, old) {
                                    let _ = rt.remove_view_from_superview(view);
                                }
                                let _ = remove_from_parent(rt, old);
                            }
                        }
                        let _ = add_child_controller(rt, cid, target);
                        if let Some(state) = rt.split_controllers.get_mut(&split) {
                            state.master = Some(target);
                        }
                        split_attach(rt, split);
                        appear(rt, target, false);
                    }
                }
            }
            DispatchValue::Void
        }
        "showDetailViewController:sender:" => {
            let target = object_arg(args, 0);
            if let Some(target) = ensure_controller(rt, target) {
                let _ = split_show_detail(rt, split, target);
            }
            DispatchValue::Void
        }
        "showViewController:sender:" => {
            let target = object_arg(args, 0);
            if let Some(target) = ensure_controller(rt, target) {
                let primary = rt.split_controllers.get(&split).and_then(|s| s.master);
                match primary.and_then(|p| ancestor_nav_controller(rt, p)) {
                    Some(nav) => {
                        let _ = nav_push(rt, nav, target, true);
                    }
                    None => {
                        let _ = split_show_detail(rt, split, target);
                    }
                }
            }
            DispatchValue::Void
        }
        "displayMode" => {
            let width = controller_view(rt, cid)
                .map(|v| view_frame(rt, v).size.width)
                .unwrap_or(1024.0);
            dv_int(split_display_mode(rt, split, width))
        }
        "preferredDisplayMode" => dv_int(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.preferred_display_mode)
                .unwrap_or(0),
        ),
        "setPreferredDisplayMode:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.preferred_display_mode = int_arg(args, 0);
            }
            rt.wave2.pending_events.push(Wave2Event::SplitDisplayChanged { split });
            DispatchValue::Void
        }
        "preferredSplitBehavior" => dv_int(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.preferred_split_behavior)
                .unwrap_or(0),
        ),
        "setPreferredSplitBehavior:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.preferred_split_behavior = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isCollapsed" => {
            // In a window the view frame rules; off-window
            // the lib model's recorded width rules.
            let in_window = controller_view(rt, cid)
                .map(|v| rt.window_of(v).is_some())
                .unwrap_or(false);
            let collapsed = if in_window {
                let width = controller_view(rt, cid)
                    .map(|v| view_frame(rt, v).size.width)
                    .unwrap_or(1024.0);
                width < SPLIT_COLLAPSE_WIDTH as f32
            } else {
                rt.split_controllers.get(&split).map(|s| s.collapsed).unwrap_or(false)
            };
            if let Some(lib) = rt.split_controllers.get_mut(&split) {
                lib.collapsed = collapsed;
            }
            dv_int(i64::from(collapsed))
        }
        "presentsWithGesture" => dv_int(i64::from(
            rt.wave2.split_ext.get(&split).map(|e| e.presents_with_gesture).unwrap_or(true),
        )),
        "setPresentsWithGesture:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.presents_with_gesture = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "primaryColumnWidth" => {
            let width = controller_view(rt, cid)
                .map(|v| view_frame(rt, v).size.width)
                .unwrap_or(1024.0);
            let ext = rt.wave2.split_ext.get(&split).cloned().unwrap_or_default();
            let value = if ext.primary_column_width > 0.0 {
                ext.primary_column_width
            } else {
                (ext.primary_column_width_fraction * width as f64)
                    .clamp(ext.minimum_primary_column_width, ext.maximum_primary_column_width)
            };
            DispatchValue::Double(value)
        }
        "primaryColumnWidthFraction" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.primary_column_width_fraction)
                .unwrap_or(0.38),
        ),
        "setPrimaryColumnWidthFraction:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 0.38,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.primary_column_width_fraction = value;
                ext.primary_column_width = 0.0;
            }
            DispatchValue::Void
        }
        "minimumPrimaryColumnWidth" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.minimum_primary_column_width)
                .unwrap_or(240.0),
        ),
        "setMinimumPrimaryColumnWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 240.0,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.minimum_primary_column_width = value;
            }
            DispatchValue::Void
        }
        "maximumPrimaryColumnWidth" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.maximum_primary_column_width)
                .unwrap_or(480.0),
        ),
        "setMaximumPrimaryColumnWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 480.0,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.maximum_primary_column_width = value;
            }
            DispatchValue::Void
        }
        "supplementaryColumnWidth" => {
            let width = controller_view(rt, cid)
                .map(|v| view_frame(rt, v).size.width)
                .unwrap_or(1024.0);
            let ext = rt.wave2.split_ext.get(&split).cloned().unwrap_or_default();
            let value = if ext.supplementary_column_width > 0.0 {
                ext.supplementary_column_width
            } else {
                (ext.supplementary_column_width_fraction * width as f64).clamp(
                    ext.minimum_supplementary_column_width,
                    ext.maximum_supplementary_column_width,
                )
            };
            DispatchValue::Double(value)
        }
        "supplementaryColumnWidthFraction" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.supplementary_column_width_fraction)
                .unwrap_or(0.38),
        ),
        "setSupplementaryColumnWidthFraction:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 0.38,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.supplementary_column_width_fraction = value;
                ext.supplementary_column_width = 0.0;
            }
            DispatchValue::Void
        }
        "minimumSupplementaryColumnWidth" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.minimum_supplementary_column_width)
                .unwrap_or(240.0),
        ),
        "setMinimumSupplementaryColumnWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 240.0,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.minimum_supplementary_column_width = value;
            }
            DispatchValue::Void
        }
        "maximumSupplementaryColumnWidth" => DispatchValue::Double(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.maximum_supplementary_column_width)
                .unwrap_or(480.0),
        ),
        "setMaximumSupplementaryColumnWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 480.0,
            };
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.maximum_supplementary_column_width = value;
            }
            DispatchValue::Void
        }
        "style" => dv_int(rt.wave2.split_ext.get(&split).map(|e| e.style).unwrap_or(0)),
        "delegate" => ref_value(
            rt.wave2.split_ext.get(&split).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "showsSecondaryOnlyButton" => dv_int(i64::from(
            rt.wave2
                .split_ext
                .get(&split)
                .map(|e| e.shows_secondary_only_button)
                .unwrap_or(true),
        )),
        "setShowsSecondaryOnlyButton:" => {
            if let Some(ext) = rt.wave2.split_ext.get_mut(&split) {
                ext.shows_secondary_only_button = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn page_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let page = PageViewControllerId(cid.0);
    let result = match selector {
        "initWithTransitionStyle:navigationOrientation:options:" => {
            let style = int_arg(args, 0);
            let orientation = int_arg(args, 1);
            if let Some(state) = rt.page_controllers.get_mut(&page) {
                state.transition_style = if style == 1 {
                    PageTransitionStyle::PageCurl
                } else {
                    PageTransitionStyle::Scroll
                };
                state.orientation = if orientation == 1 {
                    PageNavigationOrientation::Vertical
                } else {
                    PageNavigationOrientation::Horizontal
                };
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "setViewControllers:direction:animated:completion:" => {
            let list = objects_arg(args, 0);
            let animated = bool_arg(args, 2);
            let completion = object_arg(args, 3);
            let pages: Vec<ControllerId> = list
                .iter()
                .filter_map(|o| ensure_controller(rt, *o))
                .collect();
            page_set(rt, page, pages, animated);
            if completion != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block: 0,
                    completion,
                    duration: 0.0,
                });
            }
            DispatchValue::Void
        }
        "viewControllers" => DispatchValue::Objects(
            rt.page_controllers
                .get(&page)
                .and_then(|p| p.pages.get(p.current).copied())
                .map(|c| vec![c.0 as u64])
                .unwrap_or_default(),
        ),
        "dataSource" => ref_value(
            rt.wave2
                .page_controller_ext
                .get(&page)
                .map(|e| e.data_source)
                .unwrap_or_default(),
        ),
        "setDataSource:" => {
            if let Some(ext) = rt.wave2.page_controller_ext.get_mut(&page) {
                ext.data_source = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2
                .page_controller_ext
                .get(&page)
                .map(|e| e.delegate)
                .unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.page_controller_ext.get_mut(&page) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "spineLocation" => dv_int(
            rt.wave2
                .page_controller_ext
                .get(&page)
                .map(|e| e.spine_location)
                .unwrap_or(0),
        ),
        "setSpineLocation:" => {
            if let Some(ext) = rt.wave2.page_controller_ext.get_mut(&page) {
                ext.spine_location = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isDoubleSided" => dv_int(i64::from(
            rt.wave2
                .page_controller_ext
                .get(&page)
                .map(|e| e.is_double_sided)
                .unwrap_or(false),
        )),
        "setDoubleSided:" => {
            if let Some(ext) = rt.wave2.page_controller_ext.get_mut(&page) {
                ext.is_double_sided = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "transitionStyle" => dv_int(
            rt.page_controllers
                .get(&page)
                .map(|p| match p.transition_style {
                    PageTransitionStyle::PageCurl => 1,
                    PageTransitionStyle::Scroll => 0,
                })
                .unwrap_or(0),
        ),
        "navigationOrientation" => dv_int(
            rt.page_controllers
                .get(&page)
                .map(|p| match p.orientation {
                    PageNavigationOrientation::Vertical => 1,
                    PageNavigationOrientation::Horizontal => 0,
                })
                .unwrap_or(0),
        ),
        "gestureRecognizers" => {
            let existing = rt
                .wave2
                .page_controller_ext
                .get(&page)
                .map(|e| e.gesture_handles.clone())
                .unwrap_or_default();
            if !existing.is_empty() {
                DispatchValue::Objects(existing)
            } else {
                let pan = rt.alloc_aux("UIPanGestureRecognizer");
                rt.setup_aux_state(pan, "UIPanGestureRecognizer");
                let tap = rt.alloc_aux("UITapGestureRecognizer");
                rt.setup_aux_state(tap, "UITapGestureRecognizer");
                if let Some(ext) = rt.wave2.page_controller_ext.get_mut(&page) {
                    ext.gesture_handles = vec![pan, tap];
                }
                DispatchValue::Objects(vec![pan, tap])
            }
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn alert_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let alert_id = AlertId(cid.0);
    let result = match selector {
        "initWithTitle:message:preferredStyle:" => {
            let title = text_arg(args, 0);
            let message = text_arg(args, 1);
            let style = int_arg(args, 2);
            if let Some(alert) = rt.alerts.get_mut(&alert_id) {
                alert.title = title;
                alert.message = message;
                alert.style = if style == 1 {
                    AlertStyle::ActionSheet
                } else {
                    AlertStyle::Alert
                };
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "addAction:" => {
            let action = object_arg(args, 0);
            if action != 0 {
                if let Some(ext) = rt.wave2.alert_ext.get_mut(&alert_id) {
                    if !ext.action_handles.contains(&action) {
                        ext.action_handles.push(action);
                    }
                }
                let (title, action_style) = rt
                    .wave2
                    .alert_actions
                    .get(&action)
                    .map(|a| (a.title.clone(), a.style))
                    .unwrap_or_default();
                if let Some(alert) = rt.alerts.get_mut(&alert_id) {
                    alert.actions.push(AlertAction {
                        title,
                        style: match action_style {
                            1 => AlertActionStyle::Destructive,
                            2 => AlertActionStyle::Cancel,
                            _ => AlertActionStyle::Default,
                        },
                    });
                }
                if rt.alerts.get(&alert_id).map(|a| a.presented).unwrap_or(false) {
                    build_alert_card(rt, cid);
                }
            }
            DispatchValue::Void
        }
        "actions" => DispatchValue::Objects(
            rt.wave2
                .alert_ext
                .get(&alert_id)
                .map(|e| e.action_handles.clone())
                .unwrap_or_default(),
        ),
        "preferredStyle" => dv_int(
            rt.alerts
                .get(&alert_id)
                .map(|a| match a.style {
                    AlertStyle::ActionSheet => 1,
                    AlertStyle::Alert => 0,
                })
                .unwrap_or(0),
        ),
        "message" => {
            let message = rt
                .alerts
                .get(&alert_id)
                .map(|a| a.message.clone())
                .unwrap_or_default();
            if message.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(message)
            }
        }
        "setMessage:" => {
            if let Some(alert) = rt.alerts.get_mut(&alert_id) {
                alert.message = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "preferredAction" => DispatchValue::Object(
            rt.wave2
                .alert_ext
                .get(&alert_id)
                .map(|e| e.preferred_action)
                .unwrap_or(0),
        ),
        "setPreferredAction:" => {
            if let Some(ext) = rt.wave2.alert_ext.get_mut(&alert_id) {
                ext.preferred_action = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "addTextFieldWithConfigurationHandler:" => {
            let field = new_view(rt, "UITextField");
            rt.setup_view_state(field, "UITextField");
            if let Some(ext) = rt.wave2.alert_ext.get_mut(&alert_id) {
                ext.text_fields.push(field);
            }
            let handler = object_arg(args, 0);
            if handler != 0 {
                rt.wave2.pending_events.push(Wave2Event::BlockWithArg {
                    block: handler,
                    arg: field.0 as u64,
                });
            }
            DispatchValue::Void
        }
        "textFields" => DispatchValue::Objects(
            rt.wave2
                .alert_ext
                .get(&alert_id)
                .map(|e| e.text_fields.iter().map(|v| v.0 as u64).collect())
                .unwrap_or_default(),
        ),
        _ => return None,
    };
    Some(Ok(result))
}

fn search_controller_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let sid = SearchControllerId(cid.0);
    let result = match selector {
        "initWithSearchResultsController:" => {
            let results = object_arg(args, 0);
            if let Some(results) = ensure_controller(rt, results) {
                let _ = add_child_controller(rt, cid, results);
                if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                    ext.results_controller = Some(results);
                }
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "searchBar" => DispatchValue::Object(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .and_then(|e| e.search_bar)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "searchResultsController" => DispatchValue::Object(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .and_then(|e| e.results_controller)
                .map(|c| c.0 as u64)
                .unwrap_or(0),
        ),
        "isActive" => dv_int(i64::from(
            rt.search_controllers.get(&sid).map(|s| s.active).unwrap_or(false),
        )),
        "setActive:" => {
            let active = bool_arg(args, 0);
            search_set_active(rt, cid, active);
            DispatchValue::Void
        }
        "searchResultsUpdater" => ref_value(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.results_updater)
                .unwrap_or_default(),
        ),
        "setSearchResultsUpdater:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.results_updater = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.delegate)
                .unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "obscuresBackgroundDuringPresentation" => dv_int(i64::from(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.obscures_background)
                .unwrap_or(true),
        )),
        "setObscuresBackgroundDuringPresentation:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.obscures_background = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "dimsBackgroundDuringPresentation" => dv_int(i64::from(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.obscures_background)
                .unwrap_or(true),
        )),
        "setDimsBackgroundDuringPresentation:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.obscures_background = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "hidesNavigationBarDuringPresentation" => dv_int(i64::from(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.hides_nav_bar)
                .unwrap_or(true),
        )),
        "setHidesNavigationBarDuringPresentation:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.hides_nav_bar = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "automaticallyShowsCancelButton" => dv_int(i64::from(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.auto_shows_cancel)
                .unwrap_or(true),
        )),
        "setAutomaticallyShowsCancelButton:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.auto_shows_cancel = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "showsSearchResultsButton" => dv_int(i64::from(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.shows_scope_bar)
                .unwrap_or(false),
        )),
        "setShowsSearchResultsButton:" => {
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.shows_scope_bar = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "scopeButtonTitles" => DispatchValue::Texts(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .map(|e| e.scope_button_titles.clone())
                .unwrap_or_default(),
        ),
        "setScopeButtonTitles:" => {
            let titles = texts_arg(args, 0);
            if let Some(ext) = rt.wave2.search_controller_ext.get_mut(&sid) {
                ext.scope_button_titles = titles.clone();
            }
            if let Some(bar) = rt
                .wave2
                .search_controller_ext
                .get(&sid)
                .and_then(|e| e.search_bar)
            {
                if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&bar) {
                    sb.scope_titles = titles.clone();
                    sb.shows_scope_bar = !titles.is_empty();
                }
                if let Some(state) = rt.search_bars.get_mut(&bar) {
                    state.scope_titles = titles;
                }
            }
            DispatchValue::Void
        }
        "selectedScopeButtonIndex" => dv_int(
            rt.wave2
                .search_controller_ext
                .get(&sid)
                .and_then(|e| e.search_bar)
                .and_then(|bar| rt.wave2.search_bar_ext.get(&bar))
                .map(|sb| sb.selected_scope)
                .unwrap_or(0),
        ),
        "setSelectedScopeButtonIndex:" => {
            let index = int_arg(args, 0);
            if let Some(bar) = rt
                .wave2
                .search_controller_ext
                .get(&sid)
                .and_then(|e| e.search_bar)
            {
                if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&bar) {
                    sb.selected_scope = index;
                }
                if let Some(state) = rt.search_bars.get_mut(&bar) {
                    state.selected_scope = index.max(0) as usize;
                }
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn search_set_active(rt: &mut UIKitRuntime, cid: ControllerId, active: bool) {
    let sid = SearchControllerId(cid.0);
    let was = rt.search_controllers.get(&sid).map(|s| s.active).unwrap_or(false);
    if was == active {
        return;
    }
    if let Some(state) = rt.search_controllers.get_mut(&sid) {
        state.active = active;
    }
    let results = rt
        .wave2
        .search_controller_ext
        .get(&sid)
        .and_then(|e| e.results_controller);
    if let Some(results) = results {
        if active {
            if let Some(container) = controller_view(rt, cid) {
                if let Some(view) = ensure_view(rt, results) {
                    add_subview(rt, container, view);
                }
            }
            appear(rt, results, false);
        } else {
            disappear(rt, results, false);
            if let Some(view) = controller_view(rt, results) {
                let _ = rt.remove_view_from_superview(view);
            }
        }
    }
    rt.wave2.pending_events.push(Wave2Event::SearchActiveChanged {
        controller: cid,
        active,
    });
}

fn activity_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let aid = ActivityId(cid.0);
    let result = match selector {
        "initWithActivityItems:applicationActivities:" => {
            let items = objects_arg(args, 0);
            let activities = objects_arg(args, 1);
            let texts = texts_arg(args, 0);
            if let Some(ext) = rt.wave2.activity_ext.get_mut(&aid) {
                ext.items = items.iter().map(|o| ObjRef::handle(*o)).collect();
                ext.activities = activities.iter().map(|o| ObjRef::handle(*o)).collect();
            }
            if let Some(activity) = rt.activities.get_mut(&aid) {
                activity.activity_items = if texts.is_empty() {
                    items.iter().map(|o| o.to_string()).collect()
                } else {
                    texts
                };
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "activityItems" => DispatchValue::Objects(
            rt.wave2
                .activity_ext
                .get(&aid)
                .map(|e| e.items.iter().map(|i| i.id).collect())
                .unwrap_or_default(),
        ),
        "excludedActivityTypes" => DispatchValue::Texts(
            rt.wave2
                .activity_ext
                .get(&aid)
                .map(|e| e.excluded_types.clone())
                .unwrap_or_default(),
        ),
        "setExcludedActivityTypes:" => {
            if let Some(ext) = rt.wave2.activity_ext.get_mut(&aid) {
                ext.excluded_types = texts_arg(args, 0);
            }
            DispatchValue::Void
        }
        "completionWithItemsHandler" => DispatchValue::Object(
            rt.wave2
                .activity_ext
                .get(&aid)
                .map(|e| e.completion_block)
                .unwrap_or(0),
        ),
        "setCompletionWithItemsHandler:" => {
            if let Some(ext) = rt.wave2.activity_ext.get_mut(&aid) {
                ext.completion_block = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "popoverPresentationController" => DispatchValue::Object(popover_for(rt, cid)),
        "activityItemsConfiguration" => DispatchValue::Object(
            rt.wave2
                .activity_ext
                .get(&aid)
                .map(|e| e.items_configuration)
                .unwrap_or(0),
        ),
        "setActivityItemsConfiguration:" => {
            if let Some(ext) = rt.wave2.activity_ext.get_mut(&aid) {
                ext.items_configuration = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn picker_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithDocumentTypes:inMode:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.content_types = texts_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "initForOpeningContentTypes:" | "initForOpeningContentTypes:asCopy:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.content_types = texts_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "initForExportingURLs:" | "initForExportingURLs:asCopy:" | "initForMovingURLs:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.content_types = texts_arg(args, 0);
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "delegate" => {
            if is_kind(rt, cid, "UIDocumentPickerViewController") {
                ref_value(
                    rt.wave2
                        .doc_picker_ext
                        .get(&DocumentPickerId(cid.0))
                        .map(|e| e.delegate)
                        .unwrap_or_default(),
                )
            } else {
                ref_value(
                    rt.wave2
                        .image_picker_ext
                        .get(&cid)
                        .map(|e| e.delegate)
                        .unwrap_or_default(),
                )
            }
        }
        "setDelegate:" => {
            if is_kind(rt, cid, "UIDocumentPickerViewController") {
                if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                    ext.delegate = ref_arg(args, 0);
                }
            } else if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "allowsMultipleSelection" => dv_int(i64::from(
            rt.wave2
                .doc_picker_ext
                .get(&DocumentPickerId(cid.0))
                .map(|e| e.allows_multiple)
                .unwrap_or(false),
        )),
        "setAllowsMultipleSelection:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.allows_multiple = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "directoryURL" => {
            let url = rt
                .wave2
                .doc_picker_ext
                .get(&DocumentPickerId(cid.0))
                .map(|e| e.directory_url.clone())
                .unwrap_or_default();
            if url.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(url)
            }
        }
        "setDirectoryURL:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.directory_url = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "shouldShowFileExtensions" => dv_int(i64::from(
            rt.wave2
                .doc_picker_ext
                .get(&DocumentPickerId(cid.0))
                .map(|e| e.should_show_file_extensions)
                .unwrap_or(false),
        )),
        "setShouldShowFileExtensions:" => {
            if let Some(ext) = rt.wave2.doc_picker_ext.get_mut(&DocumentPickerId(cid.0)) {
                ext.should_show_file_extensions = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "sourceType" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.source_type).unwrap_or(0),
        ),
        "setSourceType:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.source_type = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "mediaTypes" => DispatchValue::Texts(
            rt.wave2
                .image_picker_ext
                .get(&cid)
                .map(|e| e.media_types.clone())
                .unwrap_or_default(),
        ),
        "setMediaTypes:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.media_types = texts_arg(args, 0);
            }
            DispatchValue::Void
        }
        "allowsEditing" => dv_int(i64::from(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.allows_editing).unwrap_or(false),
        )),
        "setAllowsEditing:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.allows_editing = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "videoQuality" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.video_quality).unwrap_or(0),
        ),
        "setVideoQuality:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.video_quality = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "videoMaximumDuration" => DispatchValue::Double(
            rt.wave2
                .image_picker_ext
                .get(&cid)
                .map(|e| e.video_maximum_duration)
                .unwrap_or(600.0),
        ),
        "setVideoMaximumDuration:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 600.0,
            };
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.video_maximum_duration = value;
            }
            DispatchValue::Void
        }
        "showsCameraControls" => dv_int(i64::from(
            rt.wave2
                .image_picker_ext
                .get(&cid)
                .map(|e| e.shows_camera_controls)
                .unwrap_or(true),
        )),
        "setShowsCameraControls:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.shows_camera_controls = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "cameraOverlayView" => DispatchValue::Object(
            rt.wave2
                .image_picker_ext
                .get(&cid)
                .and_then(|e| e.camera_overlay_view)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "setCameraOverlayView:" => {
            let view = object_arg(args, 0);
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.camera_overlay_view = if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                    Some(ViewId(view as u32))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        "cameraViewTransform" => DispatchValue::Transform(
            rt.wave2
                .image_picker_ext
                .get(&cid)
                .map(|e| e.camera_view_transform)
                .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        ),
        "setCameraViewTransform:" => {
            let transform = match args.first() {
                Some(DispatchArg::Transform(t)) => *t,
                _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            };
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.camera_view_transform = transform;
            }
            DispatchValue::Void
        }
        "cameraDevice" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.camera_device).unwrap_or(0),
        ),
        "setCameraDevice:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.camera_device = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "cameraFlashMode" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.camera_flash_mode).unwrap_or(0),
        ),
        "setCameraFlashMode:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.camera_flash_mode = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "cameraCaptureMode" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.camera_capture_mode).unwrap_or(0),
        ),
        "setCameraCaptureMode:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.camera_capture_mode = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "imageExportPreset" => dv_int(
            rt.wave2.image_picker_ext.get(&cid).map(|e| e.image_export_preset).unwrap_or(0),
        ),
        "setImageExportPreset:" => {
            if let Some(ext) = rt.wave2.image_picker_ext.get_mut(&cid) {
                ext.image_export_preset = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn table_vc_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithStyle:" => {
            if let Some(view) = controller_view(rt, cid) {
                if let Some(te) = rt.wave2.table_ext.get_mut(&view) {
                    te.style = int_arg(args, 0);
                }
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "tableView" => DispatchValue::Object(
            controller_view(rt, cid).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setTableView:" => {
            let view = object_arg(args, 0);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                if let Some(state) = rt.controllers.get_mut(&cid) {
                    state.view = Some(ViewId(view as u32));
                }
            }
            DispatchValue::Void
        }
        "clearsSelectionOnViewWillAppear" => dv_int(1),
        "setClearsSelectionOnViewWillAppear:" => DispatchValue::Void,
        "refreshControl" => {
            let view = controller_view(rt, cid).unwrap_or(ViewId(0));
            DispatchValue::Object(
                rt.wave2
                    .scroll_ext
                    .get(&view)
                    .and_then(|e| e.refresh_control)
                    .map(|v| v.0 as u64)
                    .unwrap_or(0),
            )
        }
        "setRefreshControl:" => {
            let view = controller_view(rt, cid).unwrap_or(ViewId(0));
            let refresh = object_arg(args, 0);
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&view) {
                se.refresh_control = if refresh != 0 {
                    Some(ViewId(refresh as u32))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn collection_vc_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithCollectionViewLayout:" => {
            let layout = object_arg(args, 0);
            if let Some(view) = controller_view(rt, cid) {
                if let Some(ce) = rt.wave2.collection_ext.get_mut(&view) {
                    ce.layout = if layout != 0 { Some(layout) } else { None };
                }
                if let Some(state) = rt.wave2.layouts.get_mut(&layout) {
                    state.collection = view;
                }
            }
            DispatchValue::Object(cid.0 as u64)
        }
        "collectionView" => DispatchValue::Object(
            controller_view(rt, cid).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setCollectionView:" => {
            let view = object_arg(args, 0);
            if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                if let Some(state) = rt.controllers.get_mut(&cid) {
                    state.view = Some(ViewId(view as u32));
                }
            }
            DispatchValue::Void
        }
        "clearsSelectionOnViewWillAppear" => dv_int(1),
        "setClearsSelectionOnViewWillAppear:" => DispatchValue::Void,
        "useLayoutToLayoutNavigationTransitions" => dv_int(0),
        "setUseLayoutToLayoutNavigationTransitions:" => DispatchValue::Void,
        "installsStandardGestureForInteractiveMovement" => dv_int(1),
        "setInstallsStandardGestureForInteractiveMovement:" => DispatchValue::Void,
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Dispatch: bars, items, appearances
// ---------------------------------------------------------------

fn nav_bar_dispatch(rt: &mut UIKitRuntime, bar: ViewId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "items" => DispatchValue::Objects(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .map(|e| e.items_stack.clone())
                .unwrap_or_default(),
        ),
        "setItems:" | "setItems:animated:" => {
            let items = objects_arg(args, 0);
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.items_stack = items;
            }
            DispatchValue::Void
        }
        "topItem" => DispatchValue::Object(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .and_then(|e| e.items_stack.last().copied())
                .unwrap_or(0),
        ),
        "backItem" => DispatchValue::Object(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .and_then(|e| e.items_stack.get(e.items_stack.len().saturating_sub(2)).copied())
                .unwrap_or(0),
        ),
        "pushNavigationItem:animated:" => {
            let item = object_arg(args, 0);
            if item != 0 {
                if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                    ext.items_stack.push(item);
                }
            }
            DispatchValue::Void
        }
        "popNavigationItemAnimated:" => {
            let popped = rt
                .wave2
                .nav_bar_ext
                .get_mut(&bar)
                .and_then(|e| e.items_stack.pop())
                .unwrap_or(0);
            DispatchValue::Object(popped)
        }
        "title" => {
            let title = rt.nav_bars.get(&bar).map(|b| b.title.clone()).unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setTitle:" => {
            let title = text_arg(args, 0);
            if let Some(bar_state) = rt.nav_bars.get_mut(&bar) {
                bar_state.title = title.clone();
            }
            if let Some(top) = rt
                .wave2
                .nav_bar_ext
                .get(&bar)
                .and_then(|e| e.items_stack.last().copied())
            {
                if let Some(item) = rt.wave2.nav_items.get_mut(&top) {
                    item.title = title;
                }
            }
            DispatchValue::Void
        }
        "prefersLargeTitles" => dv_int(i64::from(
            rt.nav_bars.get(&bar).map(|b| b.prefers_large_titles).unwrap_or(false),
        )),
        "setPrefersLargeTitles:" => {
            if let Some(state) = rt.nav_bars.get_mut(&bar) {
                state.prefers_large_titles = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titleTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .map(|e| e.title_attributes.clone())
                .unwrap_or_default(),
        ),
        "setTitleTextAttributes:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.title_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "largeTitleTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .map(|e| e.large_title_attributes.clone())
                .unwrap_or_default(),
        ),
        "setLargeTitleTextAttributes:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.large_title_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "barTintColor" => {
            let color = rt
                .wave2
                .nav_bar_ext
                .get(&bar)
                .and_then(|e| e.bar_tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBarTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.bar_tint_color = color;
            }
            if let Some(state) = rt.nav_bars.get_mut(&bar) {
                state.bar_tint_color = color;
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "isTranslucent" => dv_int(i64::from(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.is_translucent).unwrap_or(true),
        )),
        "setTranslucent:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.is_translucent = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "barStyle" => dv_int(rt.wave2.nav_bar_ext.get(&bar).map(|e| e.bar_style).unwrap_or(0)),
        "setBarStyle:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.bar_style = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "shadowImage" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.shadow_image).unwrap_or(0),
        ),
        "setShadowImage:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.shadow_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backIndicatorImage" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.back_indicator_image).unwrap_or(0),
        ),
        "setBackIndicatorImage:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.back_indicator_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backIndicatorTransitionMaskImage" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.back_indicator_mask).unwrap_or(0),
        ),
        "setBackIndicatorTransitionMaskImage:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.back_indicator_mask = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundImageForBarMetrics:" => {
            let metrics = int_arg(args, 0);
            DispatchValue::Object(
                rt.wave2
                    .nav_bar_ext
                    .get(&bar)
                    .and_then(|e| e.background_images.get(&metrics).copied())
                    .unwrap_or(0),
            )
        }
        "setBackgroundImage:forBarMetrics:" => {
            let image = object_arg(args, 0);
            let metrics = int_arg(args, 1);
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.background_images.insert(metrics, image);
            }
            DispatchValue::Void
        }
        "titleVerticalPositionAdjustmentForBarMetrics:" => {
            let metrics = int_arg(args, 0);
            DispatchValue::Double(
                rt.wave2
                    .nav_bar_ext
                    .get(&bar)
                    .and_then(|e| e.title_vertical_adjustments.get(&metrics).copied())
                    .unwrap_or(0.0) as f64,
            )
        }
        "setTitleVerticalPositionAdjustment:forBarMetrics:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v as f32,
                _ => 0.0,
            };
            let metrics = int_arg(args, 1);
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.title_vertical_adjustments.insert(metrics, value);
            }
            DispatchValue::Void
        }
        "standardAppearance" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.standard_appearance).unwrap_or(0),
        ),
        "setStandardAppearance:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.standard_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "scrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.scroll_edge_appearance).unwrap_or(0),
        ),
        "setScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.scroll_edge_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "compactAppearance" => DispatchValue::Object(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.compact_appearance).unwrap_or(0),
        ),
        "setCompactAppearance:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.compact_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "compactScrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2
                .nav_bar_ext
                .get(&bar)
                .map(|e| e.compact_scroll_edge_appearance)
                .unwrap_or(0),
        ),
        "setCompactScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.compact_scroll_edge_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2.nav_bar_ext.get(&bar).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.nav_bar_ext.get_mut(&bar) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "sizeThatFits:" => {
            let size = match args.first() {
                Some(DispatchArg::Size(s)) => *s,
                _ => CGSize::new(0.0, 0.0),
            };
            DispatchValue::Size(CGSize::new(size.width, nav_bar_height(rt, bar)))
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn tab_bar_dispatch(rt: &mut UIKitRuntime, bar: ViewId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "items" => DispatchValue::Objects(
            rt.wave2
                .tab_bar_ext
                .get(&bar)
                .map(|e| e.item_handles.clone())
                .unwrap_or_default(),
        ),
        "setItems:" | "setItems:animated:" => {
            let items = objects_arg(args, 0);
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.item_handles = items.clone();
            }
            let models: Vec<UITabBarItem> = items
                .iter()
                .map(|h| {
                    rt.tab_bar_items
                        .get(h)
                        .cloned()
                        .unwrap_or_else(|| UITabBarItem::new(""))
                })
                .collect();
            if let Some(state) = rt.tab_bars.get_mut(&bar) {
                state.items = models;
                state.selected_item = if items.is_empty() { None } else { Some(0) };
            }
            DispatchValue::Void
        }
        "selectedItem" => {
            let index = rt.tab_bars.get(&bar).and_then(|b| b.selected_item);
            DispatchValue::Object(
                index
                    .and_then(|i| {
                        rt.wave2
                            .tab_bar_ext
                            .get(&bar)
                            .and_then(|e| e.item_handles.get(i).copied())
                    })
                    .unwrap_or(0),
            )
        }
        "setSelectedItem:" => {
            let item = object_arg(args, 0);
            let index = rt
                .wave2
                .tab_bar_ext
                .get(&bar)
                .and_then(|e| e.item_handles.iter().position(|h| *h == item));
            if let Some(state) = rt.tab_bars.get_mut(&bar) {
                state.selected_item = index;
            }
            // Selecting through the bar drives the tab
            // controller that owns it.
            if let Some(index) = index {
                let owner = rt
                    .wave2
                    .tab_ext
                    .iter()
                    .find(|(_, e)| e.tab_bar == Some(bar))
                    .map(|(id, _)| *id);
                if let Some(tab) = owner {
                    tab_select(rt, tab, index, false);
                }
            }
            DispatchValue::Void
        }
        "tintColor" => {
            let color = rt.wave2.tab_bar_ext.get(&bar).and_then(|e| e.tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(rt.register_color(CGColor::new(0.0, 0.48, 1.0, 1.0))),
            }
        }
        "setTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.tint_color = color;
            }
            DispatchValue::Void
        }
        "barTintColor" => {
            let color = rt.wave2.tab_bar_ext.get(&bar).and_then(|e| e.bar_tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBarTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.bar_tint_color = color;
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "unselectedItemTintColor" => {
            let color = rt
                .wave2
                .tab_bar_ext
                .get(&bar)
                .and_then(|e| e.unselected_tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setUnselectedItemTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.unselected_tint_color = color;
            }
            DispatchValue::Void
        }
        "isTranslucent" => dv_int(i64::from(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.is_translucent).unwrap_or(true),
        )),
        "setTranslucent:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.is_translucent = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "barStyle" => dv_int(rt.wave2.tab_bar_ext.get(&bar).map(|e| e.bar_style).unwrap_or(0)),
        "setBarStyle:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.bar_style = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundImage" => DispatchValue::Object(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.background_image).unwrap_or(0),
        ),
        "setBackgroundImage:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.background_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "shadowImage" => DispatchValue::Object(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.shadow_image).unwrap_or(0),
        ),
        "setShadowImage:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.shadow_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selectionIndicatorImage" => DispatchValue::Object(
            rt.wave2
                .tab_bar_ext
                .get(&bar)
                .map(|e| e.selection_indicator_image)
                .unwrap_or(0),
        ),
        "setSelectionIndicatorImage:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.selection_indicator_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "itemPositioning" => dv_int(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.item_positioning).unwrap_or(0),
        ),
        "setItemPositioning:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.item_positioning = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "itemWidth" => DispatchValue::Double(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.item_width).unwrap_or(0.0) as f64,
        ),
        "setItemWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v as f32,
                _ => 0.0,
            };
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.item_width = value;
            }
            DispatchValue::Void
        }
        "itemSpacing" => DispatchValue::Double(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.item_spacing).unwrap_or(0.0) as f64,
        ),
        "setItemSpacing:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v as f32,
                _ => 0.0,
            };
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.item_spacing = value;
            }
            DispatchValue::Void
        }
        "standardAppearance" => DispatchValue::Object(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.standard_appearance).unwrap_or(0),
        ),
        "setStandardAppearance:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.standard_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "scrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.scroll_edge_appearance).unwrap_or(0),
        ),
        "setScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.scroll_edge_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "beginCustomizingItems:" => {
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.customizing = true;
            }
            DispatchValue::Void
        }
        "endCustomizingAnimated:" => {
            let was = rt
                .wave2
                .tab_bar_ext
                .get(&bar)
                .map(|e| e.customizing)
                .unwrap_or(false);
            if let Some(ext) = rt.wave2.tab_bar_ext.get_mut(&bar) {
                ext.customizing = false;
            }
            dv_int(i64::from(was))
        }
        "isCustomizing" => dv_int(i64::from(
            rt.wave2.tab_bar_ext.get(&bar).map(|e| e.customizing).unwrap_or(false),
        )),
        "sizeThatFits:" => {
            let size = match args.first() {
                Some(DispatchArg::Size(s)) => *s,
                _ => CGSize::new(0.0, 0.0),
            };
            DispatchValue::Size(CGSize::new(size.width, tab_bar_height()))
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn toolbar_dispatch(rt: &mut UIKitRuntime, bar: ViewId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "items" => DispatchValue::Objects(
            rt.wave2
                .toolbar_ext
                .get(&bar)
                .map(|e| e.item_handles.clone())
                .unwrap_or_default(),
        ),
        "setItems:" | "setItems:animated:" => {
            let items = objects_arg(args, 0);
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.item_handles = items.clone();
            }
            let models: Vec<UIBarButtonItem> = items
                .iter()
                .map(|h| {
                    rt.bar_button_items
                        .get(h)
                        .cloned()
                        .unwrap_or_else(|| UIBarButtonItem::new(""))
                })
                .collect();
            if let Some(state) = rt.toolbars.get_mut(&bar) {
                state.items = models;
            }
            DispatchValue::Void
        }
        "tintColor" => {
            let color = rt.wave2.toolbar_ext.get(&bar).and_then(|e| e.tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(rt.register_color(CGColor::new(0.0, 0.48, 1.0, 1.0))),
            }
        }
        "setTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.tint_color = color;
            }
            DispatchValue::Void
        }
        "barTintColor" => {
            let color = rt.wave2.toolbar_ext.get(&bar).and_then(|e| e.bar_tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBarTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.bar_tint_color = color;
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "isTranslucent" => dv_int(i64::from(
            rt.toolbars.get(&bar).map(|t| t.translucent).unwrap_or(true),
        )),
        "setTranslucent:" => {
            if let Some(state) = rt.toolbars.get_mut(&bar) {
                state.translucent = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "barStyle" => dv_int(
            rt.toolbars.get(&bar).map(|t| t.bar_style as i64).unwrap_or(0),
        ),
        "setBarStyle:" => {
            if let Some(state) = rt.toolbars.get_mut(&bar) {
                state.bar_style = int_arg(args, 0) as i32;
            }
            DispatchValue::Void
        }
        "backgroundImageForToolbarPosition:barMetrics:" => {
            let position = int_arg(args, 0);
            let metrics = int_arg(args, 1);
            DispatchValue::Object(
                rt.wave2
                    .toolbar_ext
                    .get(&bar)
                    .and_then(|e| e.background_images.get(&(position, metrics)).copied())
                    .unwrap_or(0),
            )
        }
        "setBackgroundImage:forToolbarPosition:barMetrics:" => {
            let image = object_arg(args, 0);
            let position = int_arg(args, 1);
            let metrics = int_arg(args, 2);
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.background_images.insert((position, metrics), image);
            }
            DispatchValue::Void
        }
        "shadowImageForToolbarPosition:" => {
            let position = int_arg(args, 0);
            DispatchValue::Object(
                rt.wave2
                    .toolbar_ext
                    .get(&bar)
                    .and_then(|e| e.shadow_images.get(&position).copied())
                    .unwrap_or(0),
            )
        }
        "setShadowImage:forToolbarPosition:" => {
            let image = object_arg(args, 0);
            let position = int_arg(args, 1);
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.shadow_images.insert(position, image);
            }
            DispatchValue::Void
        }
        "standardAppearance" => DispatchValue::Object(
            rt.wave2.toolbar_ext.get(&bar).map(|e| e.standard_appearance).unwrap_or(0),
        ),
        "setStandardAppearance:" => {
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.standard_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "scrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2.toolbar_ext.get(&bar).map(|e| e.scroll_edge_appearance).unwrap_or(0),
        ),
        "setScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.scroll_edge_appearance = object_arg(args, 0);
            }
            apply_bar_appearance(rt, bar);
            DispatchValue::Void
        }
        "compactAppearance" => DispatchValue::Object(
            rt.wave2.toolbar_ext.get(&bar).map(|e| e.compact_appearance).unwrap_or(0),
        ),
        "setCompactAppearance:" => {
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.compact_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "compactScrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2
                .toolbar_ext
                .get(&bar)
                .map(|e| e.compact_scroll_edge_appearance)
                .unwrap_or(0),
        ),
        "setCompactScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.compact_scroll_edge_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => ref_value(
            rt.wave2.toolbar_ext.get(&bar).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.toolbar_ext.get_mut(&bar) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "sizeThatFits:" => {
            let size = match args.first() {
                Some(DispatchArg::Size(s)) => *s,
                _ => CGSize::new(0.0, 0.0),
            };
            DispatchValue::Size(CGSize::new(size.width, toolbar_height()))
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn nav_item_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTitle:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "title" => {
            let item = rt.wave2.nav_items.get(&handle).cloned().unwrap_or_default();
            let title = if !item.title.is_empty() {
                item.title
            } else {
                item.owner.map(|o| rt.controller_ext(o).title).unwrap_or_default()
            };
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setTitle:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titleView" => DispatchValue::Object(
            rt.wave2
                .nav_items
                .get(&handle)
                .and_then(|i| i.title_view)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "setTitleView:" => {
            let view = object_arg(args, 0);
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.title_view = if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                    Some(ViewId(view as u32))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        "prompt" => {
            let prompt = rt
                .wave2
                .nav_items
                .get(&handle)
                .map(|i| i.prompt.clone())
                .unwrap_or_default();
            if prompt.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(prompt)
            }
        }
        "setPrompt:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.prompt = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backButtonTitle" => {
            let title = rt
                .wave2
                .nav_items
                .get(&handle)
                .map(|i| i.back_button_title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setBackButtonTitle:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.back_button_title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backBarButtonItem" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.back_bar_button_item).unwrap_or(0),
        ),
        "setBackBarButtonItem:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.back_bar_button_item = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "leftBarButtonItem" => DispatchValue::Object(
            rt.wave2
                .nav_items
                .get(&handle)
                .and_then(|i| i.left_items.first().copied())
                .unwrap_or(0),
        ),
        "setLeftBarButtonItem:" | "setLeftBarButtonItem:animated:" => {
            let item_handle = object_arg(args, 0);
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.left_items = if item_handle != 0 { vec![item_handle] } else { Vec::new() };
            }
            DispatchValue::Void
        }
        "rightBarButtonItem" => DispatchValue::Object(
            rt.wave2
                .nav_items
                .get(&handle)
                .and_then(|i| i.right_items.first().copied())
                .unwrap_or(0),
        ),
        "setRightBarButtonItem:" | "setRightBarButtonItem:animated:" => {
            let item_handle = object_arg(args, 0);
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.right_items = if item_handle != 0 { vec![item_handle] } else { Vec::new() };
            }
            DispatchValue::Void
        }
        "leftBarButtonItems" => DispatchValue::Objects(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.left_items.clone())
                .unwrap_or_default(),
        ),
        "setLeftBarButtonItems:" | "setLeftBarButtonItems:animated:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.left_items = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "rightBarButtonItems" => DispatchValue::Objects(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.right_items.clone())
                .unwrap_or_default(),
        ),
        "setRightBarButtonItems:" | "setRightBarButtonItems:animated:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.right_items = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "leftItemsSupplementBackButton" => dv_int(i64::from(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.left_supplements_back)
                .unwrap_or(false),
        )),
        "setLeftItemsSupplementBackButton:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.left_supplements_back = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "hidesBackButton" => dv_int(i64::from(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.hides_back_button)
                .unwrap_or(false),
        )),
        "setHidesBackButton:" | "setHidesBackButton:animated:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.hides_back_button = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "largeTitleDisplayMode" => dv_int(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.large_title_display_mode)
                .unwrap_or(0),
        ),
        "setLargeTitleDisplayMode:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.large_title_display_mode = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "searchController" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.search_controller).unwrap_or(0),
        ),
        "setSearchController:" => {
            let search = object_arg(args, 0);
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.search_controller = search;
            }
            DispatchValue::Void
        }
        "hidesSearchBarWhenScrolling" => dv_int(i64::from(
            rt.wave2
                .nav_items
                .get(&handle)
                .map(|i| i.hides_search_bar_when_scrolling)
                .unwrap_or(true),
        )),
        "setHidesSearchBarWhenScrolling:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.hides_search_bar_when_scrolling = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "style" => dv_int(rt.wave2.nav_items.get(&handle).map(|i| i.style).unwrap_or(0)),
        "setStyle:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.style = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titleMenuProvider" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.title_menu_provider).unwrap_or(0),
        ),
        "setTitleMenuProvider:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.title_menu_provider = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "compactAppearance" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.compact_appearance).unwrap_or(0),
        ),
        "setCompactAppearance:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.compact_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "standardAppearance" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.standard_appearance).unwrap_or(0),
        ),
        "setStandardAppearance:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.standard_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "scrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2.nav_items.get(&handle).map(|i| i.scroll_edge_appearance).unwrap_or(0),
        ),
        "setScrollEdgeAppearance:" => {
            if let Some(item) = rt.wave2.nav_items.get_mut(&handle) {
                item.scroll_edge_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn bar_item_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTitle:style:target:action:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
                item.style = if int_arg(args, 1) == 2 {
                    UIBarButtonItemStyle::Done
                } else {
                    UIBarButtonItemStyle::Plain
                };
            }
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.style = int_arg(args, 1);
                ext.target = ref_arg(args, 2);
                ext.action = text_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "initWithImage:style:target:action:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.style = if int_arg(args, 1) == 2 {
                    UIBarButtonItemStyle::Done
                } else {
                    UIBarButtonItemStyle::Plain
                };
            }
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.style = int_arg(args, 1);
                ext.image = object_arg(args, 0);
                ext.target = ref_arg(args, 2);
                ext.action = text_arg(args, 3);
            }
            DispatchValue::Object(handle)
        }
        "initWithImage:landscapeImagePhone:style:target:action:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.image = object_arg(args, 0);
                ext.landscape_image = object_arg(args, 1);
                ext.target = ref_arg(args, 3);
                ext.action = text_arg(args, 4);
            }
            DispatchValue::Object(handle)
        }
        "initWithBarButtonSystemItem:target:action:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.system_item = Some(int_arg(args, 0) as u64);
            }
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.target = ref_arg(args, 1);
                ext.action = text_arg(args, 2);
            }
            DispatchValue::Object(handle)
        }
        "initWithCustomView:" => {
            let view = object_arg(args, 0);
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.custom_view = if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                    Some(ViewId(view as u32))
                } else {
                    None
                };
            }
            DispatchValue::Object(handle)
        }
        "initWithPrimaryAction:" => {
            let action = object_arg(args, 0);
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.primary_action = ObjRef::handle(action);
            }
            if let Some(menu) = rt.wave2.menu_elements.get(&action) {
                let (title, image) = (menu.title.clone(), menu.image);
                if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                    item.title = title;
                }
                if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                    ext.image = image;
                }
            }
            DispatchValue::Object(handle)
        }
        "initWithMenu:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.menu = ref_arg(args, 0);
            }
            DispatchValue::Object(handle)
        }
        "title" => {
            let title = rt
                .bar_button_items
                .get(&handle)
                .map(|i| i.title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setTitle:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "style" => dv_int(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.style).unwrap_or(0),
        ),
        "setStyle:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.style = if int_arg(args, 0) == 2 {
                    UIBarButtonItemStyle::Done
                } else {
                    UIBarButtonItemStyle::Plain
                };
            }
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.style = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "systemItem" => dv_int(
            rt.bar_button_items
                .get(&handle)
                .and_then(|i| i.system_item)
                .map(|s| s as i64)
                .unwrap_or(-1),
        ),
        "target" => ref_value(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.target).unwrap_or_default(),
        ),
        "setTarget:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.target = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "action" => {
            let action = rt
                .wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.action.clone())
                .unwrap_or_default();
            if action.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(action)
            }
        }
        "setAction:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.action = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "image" => DispatchValue::Object(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.image).unwrap_or(0),
        ),
        "setImage:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "landscapeImagePhone" => DispatchValue::Object(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.landscape_image).unwrap_or(0),
        ),
        "setLandscapeImagePhone:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.landscape_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "customView" => DispatchValue::Object(
            rt.wave2
                .bar_item_ext
                .get(&handle)
                .and_then(|e| e.custom_view)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "setCustomView:" => {
            let view = object_arg(args, 0);
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.custom_view = if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                    Some(ViewId(view as u32))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        "isEnabled" => dv_int(i64::from(
            rt.bar_button_items.get(&handle).map(|i| i.enabled).unwrap_or(true),
        )),
        "setEnabled:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.enabled = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "tag" => dv_int(
            rt.bar_button_items.get(&handle).map(|i| i.tag as i64).unwrap_or(0),
        ),
        "setTag:" => {
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.tag = int_arg(args, 0) as i32;
            }
            DispatchValue::Void
        }
        "width" => DispatchValue::Double(
            rt.bar_button_items.get(&handle).map(|i| i.width).unwrap_or(0.0),
        ),
        "setWidth:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v,
                _ => 0.0,
            };
            if let Some(item) = rt.bar_button_items.get_mut(&handle) {
                item.width = value;
            }
            DispatchValue::Void
        }
        "tintColor" => {
            let color = rt.wave2.bar_item_ext.get(&handle).and_then(|e| e.tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.tint_color = color;
            }
            DispatchValue::Void
        }
        "possibleTitles" => DispatchValue::Texts(
            rt.wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.possible_titles.clone())
                .unwrap_or_default(),
        ),
        "setPossibleTitles:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.possible_titles = texts_arg(args, 0);
            }
            DispatchValue::Void
        }
        "menu" => ref_value(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.menu).unwrap_or_default(),
        ),
        "setMenu:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.menu = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "primaryAction" => ref_value(
            rt.wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.primary_action)
                .unwrap_or_default(),
        ),
        "setPrimaryAction:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.primary_action = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "changesSelectionAsPrimaryAction" => dv_int(i64::from(
            rt.wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.changes_selection_as_primary)
                .unwrap_or(false),
        )),
        "setChangesSelectionAsPrimaryAction:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.changes_selection_as_primary = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isSelected" => dv_int(i64::from(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.selected).unwrap_or(false),
        )),
        "setSelected:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.selected = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isHidden" => dv_int(i64::from(
            rt.wave2.bar_item_ext.get(&handle).map(|e| e.hidden).unwrap_or(false),
        )),
        "setHidden:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.hidden = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "badgeValue" => {
            let badge = rt
                .wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.badge.clone())
                .unwrap_or_default();
            if badge.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(badge)
            }
        }
        "setBadgeValue:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.badge = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "accessibilityLabel" => {
            let label = rt
                .wave2
                .bar_item_ext
                .get(&handle)
                .map(|e| e.accessibility_label.clone())
                .unwrap_or_default();
            if label.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(label)
            }
        }
        "setAccessibilityLabel:" => {
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.accessibility_label = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setTitleTextAttributes:forState:" => {
            let state = int_arg(args, 1);
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.title_attributes.insert(state, attrs_arg(args, 0));
            }
            DispatchValue::Void
        }
        "titleTextAttributesForState:" => {
            let state = int_arg(args, 0);
            DispatchValue::Attrs(
                rt.wave2
                    .bar_item_ext
                    .get(&handle)
                    .and_then(|e| e.title_attributes.get(&state).cloned())
                    .unwrap_or_default(),
            )
        }
        "setBackgroundImage:forState:barMetrics:" => {
            let image = object_arg(args, 0);
            let state = int_arg(args, 1);
            let metrics = int_arg(args, 2);
            if let Some(ext) = rt.wave2.bar_item_ext.get_mut(&handle) {
                ext.background_images.insert((state, metrics), image);
            }
            DispatchValue::Void
        }
        "backgroundImageForState:barMetrics:" => {
            let state = int_arg(args, 0);
            let metrics = int_arg(args, 1);
            DispatchValue::Object(
                rt.wave2
                    .bar_item_ext
                    .get(&handle)
                    .and_then(|e| e.background_images.get(&(state, metrics)).copied())
                    .unwrap_or(0),
            )
        }
        _ => return None,
    };
    Some(Ok(result))
}

/// Fire a bar button item's target/action (touch path).
pub fn fire_bar_item(rt: &mut UIKitRuntime, handle: u64) {
    let enabled = rt.bar_button_items.get(&handle).map(|i| i.enabled).unwrap_or(true);
    if !enabled {
        return;
    }
    let title = bar_item_title(rt, handle);
    if let Some(state) = rt
        .toolbars
        .values_mut()
        .find(|t| t.items.iter().any(|i| i.title == title))
    {
        state.tapped.push(title);
    }
    rt.wave2.pending_events.push(Wave2Event::BarItemTapped { item: handle });
    let ext = rt.wave2.bar_item_ext.get(&handle).cloned().unwrap_or_default();
    if ext.primary_action.id != 0 {
        rt.wave2.pending_events.push(Wave2Event::MenuActionChosen {
            action: ext.primary_action.id,
        });
    } else if ext.target.id != 0 && !ext.action.is_empty() {
        rt.wave2.pending_events.push(Wave2Event::Action {
            sender: ViewId(0),
            target: ext.target.id,
            action: ext.action.clone(),
        });
    }
}

fn tab_item_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTitle:image:selectedImage:" => {
            if let Some(item) = rt.tab_bar_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
            }
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.image = object_arg(args, 1);
                ext.selected_image = object_arg(args, 2);
                ext.enabled = true;
            }
            DispatchValue::Object(handle)
        }
        "initWithTabBarSystemItem:tag:" => {
            let system = int_arg(args, 0);
            let (title, symbol) = match system {
                0 => ("More", "ellipsis"),
                1 => ("Favorites", "star"),
                2 => ("Featured", "star.fill"),
                3 => ("Top Rated", "chart.bar"),
                4 => ("Recents", "clock"),
                5 => ("Contacts", "person.crop.circle"),
                6 => ("History", "clock.arrow.circlepath"),
                7 => ("Bookmarks", "bookmark"),
                8 => ("Search", "magnifyingglass"),
                9 => ("Downloads", "arrow.down.circle"),
                10 => ("Most Recent", "clock"),
                11 => ("Most Viewed", "eye"),
                _ => ("", ""),
            };
            if let Some(item) = rt.tab_bar_items.get_mut(&handle) {
                item.title = title.to_string();
            }
            let image = text::render_symbol(symbol, 25.0, 0.0)
                .map(|image| {
                    rt.register_image(ImageState {
                        image,
                        scale: 2.0,
                        orientation: 0,
                        rendering_mode: 0,
                        cap_insets: (0.0, 0.0, 0.0, 0.0),
                        resizing_mode: 0,
                        alignment_insets: (0.0, 0.0, 0.0, 0.0),
                        symbol: Some(SymbolSpec {
                            name: symbol.to_string(),
                            point_size: 25.0,
                            weight: 0.0,
                            scale: 1,
                        }),
                        tint: None,
                        name: symbol.to_string(),
                    })
                })
                .unwrap_or(0);
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.image = image;
                ext.selected_image = image;
                ext.enabled = true;
                ext.tag = int_arg(args, 1);
            }
            DispatchValue::Object(handle)
        }
        "title" => {
            let title = rt
                .tab_bar_items
                .get(&handle)
                .map(|i| i.title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "setTitle:" => {
            if let Some(item) = rt.tab_bar_items.get_mut(&handle) {
                item.title = text_arg(args, 0);
            }
            DispatchValue::Void
        }
        "image" => DispatchValue::Object(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.image).unwrap_or(0),
        ),
        "setImage:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selectedImage" => DispatchValue::Object(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.selected_image).unwrap_or(0),
        ),
        "setSelectedImage:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.selected_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "badgeValue" => {
            let badge = rt
                .tab_bar_items
                .get(&handle)
                .and_then(|i| i.badge.clone())
                .unwrap_or_default();
            if badge.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(badge)
            }
        }
        "setBadgeValue:" => {
            if let Some(item) = rt.tab_bar_items.get_mut(&handle) {
                let value = text_arg(args, 0);
                item.badge = if value.is_empty() { None } else { Some(value) };
            }
            DispatchValue::Void
        }
        "badgeColor" => {
            let color = rt.wave2.tab_item_ext.get(&handle).and_then(|e| e.badge_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(rt.register_color(CGColor::new(1.0, 0.23, 0.19, 1.0))),
            }
        }
        "setBadgeColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.badge_color = color;
            }
            DispatchValue::Void
        }
        "badgeTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .tab_item_ext
                .get(&handle)
                .map(|e| e.badge_attributes.clone())
                .unwrap_or_default(),
        ),
        "setBadgeTextAttributes:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.badge_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "isEnabled" => dv_int(i64::from(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.enabled).unwrap_or(true),
        )),
        "setEnabled:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.enabled = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "tag" => dv_int(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.tag).unwrap_or(0),
        ),
        "setTag:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.tag = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titlePositionAdjustment" => {
            let (x, y) = rt
                .wave2
                .tab_item_ext
                .get(&handle)
                .map(|e| e.title_position_adjustment)
                .unwrap_or((0.0, 0.0));
            DispatchValue::Point(CGPoint::new(x, y))
        }
        "setTitlePositionAdjustment:" => {
            let point = match args.first() {
                Some(DispatchArg::Point(p)) => *p,
                _ => CGPoint::new(0.0, 0.0),
            };
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.title_position_adjustment = (point.x, point.y);
            }
            DispatchValue::Void
        }
        "imageInsets" => {
            let (t, l, b, r) = rt
                .wave2
                .tab_item_ext
                .get(&handle)
                .map(|e| e.image_insets)
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            DispatchValue::Insets(t, l, b, r)
        }
        "setImageInsets:" => {
            let insets = match args.first() {
                Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.image_insets = insets;
            }
            DispatchValue::Void
        }
        "landscapeImagePhone" => DispatchValue::Object(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.landscape_image).unwrap_or(0),
        ),
        "setLandscapeImagePhone:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.landscape_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "landscapeImagePhoneInsets" => {
            let (t, l, b, r) = rt
                .wave2
                .tab_item_ext
                .get(&handle)
                .map(|e| e.landscape_insets)
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            DispatchValue::Insets(t, l, b, r)
        }
        "setLandscapeImagePhoneInsets:" => {
            let insets = match args.first() {
                Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                _ => (0.0, 0.0, 0.0, 0.0),
            };
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.landscape_insets = insets;
            }
            DispatchValue::Void
        }
        "scrollEdgeAppearance" => DispatchValue::Object(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.scroll_edge_appearance).unwrap_or(0),
        ),
        "setScrollEdgeAppearance:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.scroll_edge_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "standardAppearance" => DispatchValue::Object(
            rt.wave2.tab_item_ext.get(&handle).map(|e| e.standard_appearance).unwrap_or(0),
        ),
        "setStandardAppearance:" => {
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.standard_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "setTitleTextAttributes:forState:" => {
            let state = int_arg(args, 1);
            if let Some(ext) = rt.wave2.tab_item_ext.get_mut(&handle) {
                ext.title_attributes.insert(state, attrs_arg(args, 0));
            }
            DispatchValue::Void
        }
        "titleTextAttributesForState:" => {
            let state = int_arg(args, 0);
            DispatchValue::Attrs(
                rt.wave2
                    .tab_item_ext
                    .get(&handle)
                    .and_then(|e| e.title_attributes.get(&state).cloned())
                    .unwrap_or_default(),
            )
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn appearance_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let kind = rt.wave2.appearances.get(&handle).map(|a| a.kind).unwrap_or(0);
    let result = match selector {
        "configureWithDefaultBackground" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_effect = 1;
                state.background_color = None;
            }
            DispatchValue::Void
        }
        "configureWithOpaqueBackground" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_effect = 0;
                state.background_color = Some(CGColor::white());
            }
            DispatchValue::Void
        }
        "configureWithTransparentBackground" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_effect = 0;
                state.background_color = Some(CGColor::clear());
                state.shadow_color = Some(CGColor::clear());
            }
            DispatchValue::Void
        }
        "backgroundColor" => {
            let color = rt
                .wave2
                .appearances
                .get(&handle)
                .and_then(|a| a.background_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBackgroundColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_color = color;
                state.background_effect = 0;
            }
            DispatchValue::Void
        }
        "backgroundEffect" => DispatchValue::Object(
            rt.wave2.appearances.get(&handle).map(|a| a.background_effect).unwrap_or(0),
        ),
        "setBackgroundEffect:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_effect = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundImage" => DispatchValue::Object(
            rt.wave2.appearances.get(&handle).map(|a| a.background_image).unwrap_or(0),
        ),
        "setBackgroundImage:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundImageContentMode" => dv_int(
            rt.wave2
                .appearances
                .get(&handle)
                .map(|a| a.background_image_content_mode)
                .unwrap_or(0),
        ),
        "setBackgroundImageContentMode:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.background_image_content_mode = int_arg(args, 0);
            }
            DispatchValue::Void
        }
        "shadowColor" => {
            let color = rt.wave2.appearances.get(&handle).and_then(|a| a.shadow_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setShadowColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.shadow_color = color;
            }
            DispatchValue::Void
        }
        "shadowImage" => DispatchValue::Object(
            rt.wave2.appearances.get(&handle).map(|a| a.shadow_image).unwrap_or(0),
        ),
        "setShadowImage:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.shadow_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titleTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .appearances
                .get(&handle)
                .map(|a| a.title_attributes.clone())
                .unwrap_or_default(),
        ),
        "setTitleTextAttributes:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.title_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "largeTitleTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .appearances
                .get(&handle)
                .map(|a| a.large_title_attributes.clone())
                .unwrap_or_default(),
        ),
        "setLargeTitleTextAttributes:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.large_title_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "buttonAppearance" => {
            let existing = rt.wave2.appearances.get(&handle).map(|a| a.button_appearance).unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let child = rt.alloc_aux("UIBarButtonItemAppearance");
                rt.setup_aux_state(child, "UIBarButtonItemAppearance");
                if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                    state.button_appearance = child;
                }
                DispatchValue::Object(child)
            }
        }
        "setButtonAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.button_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "backButtonAppearance" => {
            let existing = rt.wave2.appearances.get(&handle).map(|a| a.back_button_appearance).unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let child = rt.alloc_aux("UIBarButtonItemAppearance");
                rt.setup_aux_state(child, "UIBarButtonItemAppearance");
                if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                    state.back_button_appearance = child;
                }
                DispatchValue::Object(child)
            }
        }
        "setBackButtonAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.back_button_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "doneButtonAppearance" => {
            let existing = rt.wave2.appearances.get(&handle).map(|a| a.done_button_appearance).unwrap_or(0);
            if existing != 0 {
                DispatchValue::Object(existing)
            } else {
                let child = rt.alloc_aux("UIBarButtonItemAppearance");
                rt.setup_aux_state(child, "UIBarButtonItemAppearance");
                if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                    state.done_button_appearance = child;
                }
                DispatchValue::Object(child)
            }
        }
        "setDoneButtonAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.done_button_appearance = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "stackedLayoutAppearance" => appearance_child(rt, handle, 0),
        "setStackedLayoutAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.stacked_item = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "inlineLayoutAppearance" => appearance_child(rt, handle, 1),
        "setInlineLayoutAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.inline_item = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "compactInlineLayoutAppearance" => appearance_child(rt, handle, 2),
        "setCompactInlineLayoutAppearance:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.compact_item = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selectionIndicatorImage" => DispatchValue::Object(
            rt.wave2
                .appearances
                .get(&handle)
                .map(|a| a.selection_indicator_image)
                .unwrap_or(0),
        ),
        "setSelectionIndicatorImage:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.selection_indicator_image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selectionIndicatorTintColor" => {
            let color = rt
                .wave2
                .appearances
                .get(&handle)
                .and_then(|a| a.selection_indicator_tint_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setSelectionIndicatorTintColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.selection_indicator_tint_color = color;
            }
            DispatchValue::Void
        }
        "normal" => appearance_child(rt, handle, 3),
        "setNormal:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.normal_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "highlighted" => appearance_child(rt, handle, 4),
        "setHighlighted:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.highlighted_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "disabled" => appearance_child(rt, handle, 5),
        "setDisabled:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.disabled_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "focused" => appearance_child(rt, handle, 6),
        "setFocused:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.focused_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selected" => appearance_child(rt, handle, 7),
        "setSelected:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.selected_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "unselected" => appearance_child(rt, handle, 8),
        "setUnselected:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.unselected_state = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "badgeTextAttributes" => DispatchValue::Attrs(
            rt.wave2
                .appearances
                .get(&handle)
                .map(|a| a.badge_attributes.clone())
                .unwrap_or_default(),
        ),
        "setBadgeTextAttributes:" => {
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.badge_attributes = attrs_arg(args, 0);
            }
            DispatchValue::Void
        }
        "badgeBackgroundColor" => {
            let color = rt.wave2.appearances.get(&handle).and_then(|a| a.badge_background);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBadgeBackgroundColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.badge_background = color;
            }
            DispatchValue::Void
        }
        "iconColor" => {
            let color = rt.wave2.appearances.get(&handle).and_then(|a| a.icon_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setIconColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
                state.icon_color = color;
            }
            DispatchValue::Void
        }
        "initWithBarAppearance:" | "initWithNavigationBarAppearance:" | "initWithTabBarAppearance:"
        | "initWithToolbarAppearance:" | "initWithBarButtonItemAppearance:"
        | "initWithBarButtonItemStateAppearance:" | "initWithTabBarItemAppearance:"
        | "initWithTabBarItemStateAppearance:" => {
            let source = object_arg(args, 0);
            if let Some(state) = rt.wave2.appearances.get(&source).cloned() {
                rt.wave2.appearances.insert(handle, AppearanceState { kind, ..state });
            }
            DispatchValue::Object(handle)
        }
        _ => return None,
    };
    Some(Ok(result))
}

/// Lazily create a nested appearance object (slot selects the
/// field: 0 stacked, 1 inline, 2 compact, 3 normal, 4
/// highlighted, 5 disabled, 6 focused, 7 selected, 8
/// unselected).
fn appearance_child(rt: &mut UIKitRuntime, handle: u64, slot: i64) -> DispatchValue {
    let existing = rt
        .wave2
        .appearances
        .get(&handle)
        .map(|a| match slot {
            0 => a.stacked_item,
            1 => a.inline_item,
            2 => a.compact_item,
            3 => a.normal_state,
            4 => a.highlighted_state,
            5 => a.disabled_state,
            6 => a.focused_state,
            7 => a.selected_state,
            _ => a.unselected_state,
        })
        .unwrap_or(0);
    if existing != 0 {
        return DispatchValue::Object(existing);
    }
    let class = match slot {
        0..=2 => "UITabBarItemAppearance",
        3..=6 => "UIBarButtonItemStateAppearance",
        _ => "UITabBarItemStateAppearance",
    };
    let child = rt.alloc_aux(class);
    rt.setup_aux_state(child, class);
    if let Some(state) = rt.wave2.appearances.get_mut(&handle) {
        match slot {
            0 => state.stacked_item = child,
            1 => state.inline_item = child,
            2 => state.compact_item = child,
            3 => state.normal_state = child,
            4 => state.highlighted_state = child,
            5 => state.disabled_state = child,
            6 => state.focused_state = child,
            7 => state.selected_state = child,
            _ => state.unselected_state = child,
        }
    }
    DispatchValue::Object(child)
}

fn alert_action_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "initWithTitle:style:handler:" => {
            if let Some(action) = rt.wave2.alert_actions.get_mut(&handle) {
                action.title = text_arg(args, 0);
                action.style = int_arg(args, 1);
                action.handler_block = object_arg(args, 2);
                action.enabled = true;
            }
            DispatchValue::Object(handle)
        }
        "title" => {
            let title = rt
                .wave2
                .alert_actions
                .get(&handle)
                .map(|a| a.title.clone())
                .unwrap_or_default();
            if title.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(title)
            }
        }
        "style" => dv_int(
            rt.wave2.alert_actions.get(&handle).map(|a| a.style).unwrap_or(0),
        ),
        "isEnabled" => dv_int(i64::from(
            rt.wave2.alert_actions.get(&handle).map(|a| a.enabled).unwrap_or(true),
        )),
        "setEnabled:" => {
            if let Some(action) = rt.wave2.alert_actions.get_mut(&handle) {
                action.enabled = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "image" => DispatchValue::Object(
            rt.wave2.alert_actions.get(&handle).map(|a| a.image).unwrap_or(0),
        ),
        "setImage:" => {
            if let Some(action) = rt.wave2.alert_actions.get_mut(&handle) {
                action.image = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "titleTextColor" => {
            let color = rt
                .wave2
                .alert_actions
                .get(&handle)
                .and_then(|a| a.title_text_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setTitleTextColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(action) = rt.wave2.alert_actions.get_mut(&handle) {
                action.title_text_color = color;
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn popover_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let popover_id = PopoverId(handle as u32);
    let result = match selector {
        "initWithPresentedViewController:presentingViewController:" => {
            let presented = object_arg(args, 0);
            let presented_cid = ensure_controller(rt, presented);
            if let Some(state) = rt.popovers.get_mut(&popover_id) {
                state.presented_controller = presented_cid;
            }
            DispatchValue::Object(handle)
        }
        "presentedViewController" => DispatchValue::Object(
            rt.popovers
                .get(&popover_id)
                .and_then(|p| p.presented_controller)
                .map(|c| c.0 as u64)
                .unwrap_or(0),
        ),
        "presentingViewController" => {
            let presented = rt
                .popovers
                .get(&popover_id)
                .and_then(|p| p.presented_controller);
            DispatchValue::Object(
                presented
                    .and_then(|c| rt.controller_ext(c).presenting)
                    .map(|c| c.0 as u64)
                    .unwrap_or(0),
            )
        }
        "sourceView" => DispatchValue::Object(
            rt.popovers
                .get(&popover_id)
                .and_then(|p| p.source_view)
                .map(|v| v.0 as u64)
                .unwrap_or(0),
        ),
        "setSourceView:" => {
            let view = object_arg(args, 0);
            if let Some(state) = rt.popovers.get_mut(&popover_id) {
                state.source_view = if view != 0 && rt.views.contains_key(&ViewId(view as u32)) {
                    Some(ViewId(view as u32))
                } else {
                    None
                };
            }
            DispatchValue::Void
        }
        "sourceRect" => DispatchValue::Rect(
            rt.popovers
                .get(&popover_id)
                .map(|p| p.source_rect)
                .unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)),
        ),
        "setSourceRect:" => {
            if let Some(state) = rt.popovers.get_mut(&popover_id) {
                state.source_rect = rect_arg(args, 0);
            }
            DispatchValue::Void
        }
        "barButtonItem" => DispatchValue::Object(
            rt.wave2.popover_ext.get(&popover_id).map(|e| e.bar_button_item).unwrap_or(0),
        ),
        "setBarButtonItem:" => {
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.bar_button_item = object_arg(args, 0);
            }
            DispatchValue::Void
        }
        "permittedArrowDirections" => dv_int(
            rt.popovers
                .get(&popover_id)
                .map(|p| p.permitted_arrow_directions as i64)
                .unwrap_or(15),
        ),
        "setPermittedArrowDirections:" => {
            if let Some(state) = rt.popovers.get_mut(&popover_id) {
                state.permitted_arrow_directions = int_arg(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "presentPopover" => {
            if let Some(popover) = rt.popovers.get_mut(&popover_id) {
                popover.presented = true;
            }
            DispatchValue::Void
        }
        "dismissPopover" => {
            if let Some(popover) = rt.popovers.get_mut(&popover_id) {
                popover.presented = false;
            }
            rt.wave2.pending_events.push(Wave2Event::PopoverDismissed {
                popover: popover_id,
            });
            DispatchValue::Void
        }
        "arrowDirection" => dv_int(
            rt.popovers
                .get(&popover_id)
                .map(|p| p.arrow_direction as i64)
                .unwrap_or(0),
        ),
        "delegate" => ref_value(
            rt.wave2.popover_ext.get(&popover_id).map(|e| e.delegate).unwrap_or_default(),
        ),
        "setDelegate:" => {
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.delegate = ref_arg(args, 0);
            }
            DispatchValue::Void
        }
        "passthroughViews" => DispatchValue::Objects(
            rt.wave2
                .popover_ext
                .get(&popover_id)
                .map(|e| e.passthrough_views.iter().map(|v| v.0 as u64).collect())
                .unwrap_or_default(),
        ),
        "setPassthroughViews:" => {
            let views = objects_arg(args, 0);
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.passthrough_views = views
                    .iter()
                    .filter(|v| rt.views.contains_key(&ViewId(**v as u32)))
                    .map(|v| ViewId(*v as u32))
                    .collect();
            }
            DispatchValue::Void
        }
        "backgroundColor" => {
            let color = rt
                .wave2
                .popover_ext
                .get(&popover_id)
                .and_then(|e| e.background_color);
            match color {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setBackgroundColor:" => {
            let color = rt.color(object_arg(args, 0));
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.background_color = color;
            }
            DispatchValue::Void
        }
        "popoverLayoutMargins" => {
            let (t, l, b, r) = rt
                .wave2
                .popover_ext
                .get(&popover_id)
                .map(|e| e.layout_margins)
                .unwrap_or((10.0, 10.0, 10.0, 10.0));
            DispatchValue::Insets(t, l, b, r)
        }
        "setPopoverLayoutMargins:" => {
            let insets = match args.first() {
                Some(DispatchArg::Insets(t, l, b, r)) => (*t, *l, *b, *r),
                _ => (10.0, 10.0, 10.0, 10.0),
            };
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.layout_margins = insets;
            }
            DispatchValue::Void
        }
        "canOverlapSourceViewRect" => dv_int(i64::from(
            rt.wave2
                .popover_ext
                .get(&popover_id)
                .map(|e| e.can_overlap_source)
                .unwrap_or(false),
        )),
        "setCanOverlapSourceViewRect:" => {
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.can_overlap_source = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "popoverBackgroundViewClass" => {
            let name = rt
                .wave2
                .popover_ext
                .get(&popover_id)
                .map(|e| e.popover_background_view_class.clone())
                .unwrap_or_default();
            if name.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(name)
            }
        }
        "setPopoverBackgroundViewClass:" => {
            let class = class_name_arg(rt, args, 0);
            if let Some(ext) = rt.wave2.popover_ext.get_mut(&popover_id) {
                ext.popover_background_view_class = class;
            }
            DispatchValue::Void
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn sheet_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "detents" => DispatchValue::Objects(
            rt.wave2.sheets.get(&handle).map(|s| s.detents.clone()).unwrap_or_default(),
        ),
        "setDetents:" => {
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.detents = objects_arg(args, 0);
            }
            DispatchValue::Void
        }
        "selectedDetentIdentifier" => {
            let detent = rt.wave2.sheets.get(&handle).map(|s| s.selected_detent).unwrap_or(0);
            let identifier = rt
                .wave2
                .detents
                .get(&detent)
                .map(|d| d.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "setSelectedDetentIdentifier:" => {
            let identifier = text_arg(args, 0);
            let detent = rt
                .wave2
                .detents
                .iter()
                .find(|(_, d)| d.identifier == identifier)
                .map(|(h, _)| *h)
                .unwrap_or(0);
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.selected_detent = detent;
            }
            DispatchValue::Void
        }
        "largestUndimmedDetentIdentifier" => {
            let detent = rt.wave2.sheets.get(&handle).map(|s| s.largest_undimmed).unwrap_or(0);
            let identifier = rt
                .wave2
                .detents
                .get(&detent)
                .map(|d| d.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "setLargestUndimmedDetentIdentifier:" => {
            let identifier = text_arg(args, 0);
            let detent = rt
                .wave2
                .detents
                .iter()
                .find(|(_, d)| d.identifier == identifier)
                .map(|(h, _)| *h)
                .unwrap_or(0);
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.largest_undimmed = detent;
            }
            DispatchValue::Void
        }
        "prefersGrabberVisible" => dv_int(i64::from(
            rt.wave2.sheets.get(&handle).map(|s| s.prefers_grabber).unwrap_or(false),
        )),
        "setPrefersGrabberVisible:" => {
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.prefers_grabber = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "prefersScrollingExpandsWhenScrolledToEdge" => dv_int(i64::from(
            rt.wave2
                .sheets
                .get(&handle)
                .map(|s| s.prefers_scrolling_expands)
                .unwrap_or(true),
        )),
        "setPrefersScrollingExpandsWhenScrolledToEdge:" => {
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.prefers_scrolling_expands = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "widthFollowsPreferredContentSizeWhenEdgeAttached" => dv_int(i64::from(
            rt.wave2
                .sheets
                .get(&handle)
                .map(|s| s.width_follows_content)
                .unwrap_or(false),
        )),
        "setWidthFollowsPreferredContentSizeWhenEdgeAttached:" => {
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.width_follows_content = bool_arg(args, 0);
            }
            DispatchValue::Void
        }
        "preferredCornerRadius" => DispatchValue::Double(
            rt.wave2.sheets.get(&handle).map(|s| s.corner_radius).unwrap_or(0.0) as f64,
        ),
        "setPreferredCornerRadius:" => {
            let value = match args.first() {
                Some(DispatchArg::Number(v)) => *v as f32,
                _ => 0.0,
            };
            if let Some(sheet) = rt.wave2.sheets.get_mut(&handle) {
                sheet.corner_radius = value;
            }
            DispatchValue::Void
        }
        "animateChanges:" => {
            let block = object_arg(args, 0);
            if block != 0 {
                rt.wave2.pending_events.push(Wave2Event::Animate {
                    block,
                    completion: 0,
                    duration: 0.3,
                });
            }
            DispatchValue::Void
        }
        "presentedViewController" => DispatchValue::Object(
            rt.wave2
                .sheets
                .get(&handle)
                .and_then(|s| s.owner)
                .map(|c| c.0 as u64)
                .unwrap_or(0),
        ),
        "presentingViewController" => {
            let owner = rt.wave2.sheets.get(&handle).and_then(|s| s.owner);
            DispatchValue::Object(
                owner
                    .and_then(|c| rt.controller_ext(c).presenting)
                    .map(|c| c.0 as u64)
                    .unwrap_or(0),
            )
        }
        _ => return None,
    };
    Some(Ok(result))
}

fn detent_dispatch(rt: &mut UIKitRuntime, handle: u64, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "identifier" => {
            let identifier = rt
                .wave2
                .detents
                .get(&handle)
                .map(|d| d.identifier.clone())
                .unwrap_or_default();
            if identifier.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(identifier)
            }
        }
        "initWithIdentifier:resolver:" => {
            if let Some(detent) = rt.wave2.detents.get_mut(&handle) {
                detent.kind = 2;
                detent.identifier = text_arg(args, 0);
                detent.resolver_block = object_arg(args, 1);
            }
            DispatchValue::Object(handle)
        }
        _ => return None,
    };
    Some(Ok(result))
}

// ---------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------

fn generic_controller_dispatch(rt: &mut UIKitRuntime, cid: ControllerId, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match selector {
        "sheetPresentationController" => DispatchValue::Object(sheet_for(rt, cid)),
        "presentationController" => {
            let style = rt.controller_ext(cid).modal_style;
            if style == 7 {
                DispatchValue::Object(popover_for(rt, cid))
            } else {
                DispatchValue::Object(sheet_for(rt, cid))
            }
        }
        "toolbarItems" => DispatchValue::Objects(rt.controller_ext(cid).toolbar_items.clone()),
        "transitioningDelegate" => DispatchValue::Object(0),
        "setTransitioningDelegate:" => DispatchValue::Void,
        "searchItem" => DispatchValue::Object(rt.controller_ext(cid).search_item),
        "setSearchItem:" => {
            rt.controller_ext_mut(cid).search_item = object_arg(args, 0);
            DispatchValue::Void
        }
        "contentUnavailableConfiguration" => {
            DispatchValue::Object(rt.controller_ext(cid).content_unavailable_configuration)
        }
        _ => return None,
    };
    Some(Ok(result))
}

pub fn dispatch_class(rt: &mut UIKitRuntime, class_name: &str, selector: &str, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match (class_name, selector) {
        ("UIAlertController", "alertControllerWithTitle:message:preferredStyle:") => {
            let handle = rt.alloc_object("UIAlertController").unwrap_or(0);
            if let Some(cid) = ensure_controller(rt, handle) {
                let _ = alert_dispatch(rt, cid, "initWithTitle:message:preferredStyle:", args);
            }
            DispatchValue::Object(handle)
        }
        ("UIAlertAction", "actionWithTitle:style:handler:") => {
            let handle = rt.alloc_aux("UIAlertAction");
            rt.setup_aux_state(handle, "UIAlertAction");
            let _ = alert_action_dispatch(rt, handle, "initWithTitle:style:handler:", args);
            DispatchValue::Object(handle)
        }
        ("UIImagePickerController", "isSourceTypeAvailable:") => {
            dv_int(i64::from(int_arg(args, 0) != 1))
        }
        ("UIImagePickerController", "availableMediaTypesForSourceType:") => {
            DispatchValue::Texts(vec!["public.image".to_string(), "public.movie".to_string()])
        }
        ("UIImagePickerController", "isCameraDeviceAvailable:") => dv_int(0),
        ("UIImagePickerController", "isFlashAvailableForCameraDevice:") => dv_int(0),
        ("UISheetPresentationControllerDetent", "mediumDetent") => {
            let handle = rt.alloc_aux("UISheetPresentationControllerDetent");
            rt.wave2.detents.insert(
                handle,
                DetentState {
                    kind: 0,
                    identifier: "com.apple.UIKit.medium".to_string(),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UISheetPresentationControllerDetent", "largeDetent") => {
            let handle = rt.alloc_aux("UISheetPresentationControllerDetent");
            rt.wave2.detents.insert(
                handle,
                DetentState {
                    kind: 1,
                    identifier: "com.apple.UIKit.large".to_string(),
                    ..Default::default()
                },
            );
            DispatchValue::Object(handle)
        }
        ("UISheetPresentationControllerDetent", "customDetentWithIdentifier:resolver:") => {
            let handle = rt.alloc_aux("UISheetPresentationControllerDetent");
            rt.setup_aux_state(handle, "UISheetPresentationControllerDetent");
            let _ = detent_dispatch(rt, handle, "initWithIdentifier:resolver:", args);
            DispatchValue::Object(handle)
        }
        _ => return None,
    };
    Some(Ok(result))
}

pub fn dispatch_value(rt: &mut UIKitRuntime, _class_name: &str, selector: &str, object: u64, args: &[DispatchArg]) -> Option<Result<DispatchValue, UIKitError>> {
    if rt.wave2.nav_items.contains_key(&object) {
        return nav_item_dispatch(rt, object, selector, args);
    }
    if rt.tab_bar_items.contains_key(&object) {
        return tab_item_dispatch(rt, object, selector, args);
    }
    if rt.bar_button_items.contains_key(&object) {
        return bar_item_dispatch(rt, object, selector, args);
    }
    if rt.wave2.alert_actions.contains_key(&object) {
        return alert_action_dispatch(rt, object, selector, args);
    }
    if rt.wave2.appearances.contains_key(&object) {
        return appearance_dispatch(rt, object, selector, args);
    }
    if rt.popovers.contains_key(&PopoverId(object as u32)) {
        rt.wave2
            .popover_ext
            .entry(PopoverId(object as u32))
            .or_insert_with(PopoverExt::default);
        return popover_dispatch(rt, object, selector, args);
    }
    if rt.wave2.sheets.contains_key(&object) {
        return sheet_dispatch(rt, object, selector, args);
    }
    if rt.wave2.detents.contains_key(&object) {
        return detent_dispatch(rt, object, selector, args);
    }
    let view = ViewId(object as u32);
    if rt.nav_bars.contains_key(&view) {
        setup_view_state(rt, view, "UINavigationBar");
        seed_bar_items_from_lib(rt, view);
        return nav_bar_dispatch(rt, view, selector, args);
    }
    if rt.tab_bars.contains_key(&view) {
        setup_view_state(rt, view, "UITabBar");
        seed_bar_items_from_lib(rt, view);
        return tab_bar_dispatch(rt, view, selector, args);
    }
    if rt.toolbars.contains_key(&view) {
        setup_view_state(rt, view, "UIToolbar");
        seed_bar_items_from_lib(rt, view);
        return toolbar_dispatch(rt, view, selector, args);
    }
    let cid = ensure_controller(rt, object)?;
    if let Some(result) = generic_controller_dispatch(rt, cid, selector, args) {
        return Some(result);
    }
    if is_kind(rt, cid, "UIImagePickerController") || is_kind(rt, cid, "UIDocumentPickerViewController") {
        if let Some(result) = picker_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UIAlertController") {
        if let Some(result) = alert_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UISearchController") {
        if let Some(result) = search_controller_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UIActivityViewController") {
        if let Some(result) = activity_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UITableViewController") {
        if let Some(result) = table_vc_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UICollectionViewController") {
        if let Some(result) = collection_vc_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UINavigationController") {
        if let Some(result) = nav_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UITabBarController") {
        if let Some(result) = tab_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UISplitViewController") {
        if let Some(result) = split_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    if is_kind(rt, cid, "UIPageViewController") {
        if let Some(result) = page_dispatch(rt, cid, selector, args) {
            return Some(result);
        }
    }
    None
}

// ---------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------

pub fn declared_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    match class {
        "UINavigationController" => vec![
            ("initWithRootViewController:", "@@:@"),
            ("initWithNavigationBarClass:toolbarClass:", "@@:@@"),
            ("pushViewController:animated:", "v@:@B"),
            ("popViewControllerAnimated:", "@@:B"),
            ("popToRootViewControllerAnimated:", "@@:B"),
            ("popToViewController:animated:", "@@:@B"),
            ("setViewControllers:", "v@:@"),
            ("setViewControllers:animated:", "v@:@B"),
            ("viewControllers", "@@:"),
            ("topViewController", "@@:"),
            ("visibleViewController", "@@:"),
            ("navigationBar", "@@:"),
            ("toolbar", "@@:"),
            ("setNavigationBarHidden:", "v@:B"),
            ("setNavigationBarHidden:animated:", "v@:BB"),
            ("isNavigationBarHidden", "B@:"),
            ("setToolbarHidden:", "v@:B"),
            ("setToolbarHidden:animated:", "v@:BB"),
            ("isToolbarHidden", "B@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("interactivePopGestureRecognizer", "@@:"),
            ("barHideOnSwipeGestureRecognizer", "@@:"),
            ("barTapGestureRecognizer", "@@:"),
            ("hidesBarsOnSwipe", "B@:"),
            ("setHidesBarsOnSwipe:", "v@:B"),
            ("hidesBarsOnTap", "B@:"),
            ("setHidesBarsOnTap:", "v@:B"),
            ("hidesBarsWhenKeyboardAppears", "B@:"),
            ("setHidesBarsWhenKeyboardAppears:", "v@:B"),
            ("hidesBarsWhenVerticallyCompact", "B@:"),
            ("setHidesBarsWhenVerticallyCompact:", "v@:B"),
            ("viewControllersForUnwindSegueAction:fromViewController:withSender:", "@@:@:@"),
        ],
        "UITabBarController" => vec![
            ("setViewControllers:", "v@:@"),
            ("setViewControllers:animated:", "v@:@B"),
            ("viewControllers", "@@:"),
            ("selectedIndex", "q@:"),
            ("setSelectedIndex:", "v@:q"),
            ("selectedViewController", "@@:"),
            ("setSelectedViewController:", "v@:@"),
            ("tabBar", "@@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("customizableViewControllers", "@@:"),
            ("setCustomizableViewControllers:", "v@:@"),
            ("moreNavigationController", "@@:"),
        ],
        "UISplitViewController" => vec![
            ("initWithStyle:", "@@:q"),
            ("viewControllers", "@@:"),
            ("setViewControllers:", "v@:@"),
            ("viewControllerForColumn:", "@@:q"),
            ("setViewController:forColumn:", "v@:@q"),
            ("showDetailViewController:sender:", "v@:@@"),
            ("showViewController:sender:", "v@:@@"),
            ("displayMode", "q@:"),
            ("preferredDisplayMode", "q@:"),
            ("setPreferredDisplayMode:", "v@:q"),
            ("preferredSplitBehavior", "q@:"),
            ("setPreferredSplitBehavior:", "v@:q"),
            ("isCollapsed", "B@:"),
            ("presentsWithGesture", "B@:"),
            ("setPresentsWithGesture:", "v@:B"),
            ("primaryColumnWidth", "d@:"),
            ("primaryColumnWidthFraction", "d@:"),
            ("setPrimaryColumnWidthFraction:", "v@:d"),
            ("minimumPrimaryColumnWidth", "d@:"),
            ("setMinimumPrimaryColumnWidth:", "v@:d"),
            ("maximumPrimaryColumnWidth", "d@:"),
            ("setMaximumPrimaryColumnWidth:", "v@:d"),
            ("supplementaryColumnWidth", "d@:"),
            ("supplementaryColumnWidthFraction", "d@:"),
            ("setSupplementaryColumnWidthFraction:", "v@:d"),
            ("minimumSupplementaryColumnWidth", "d@:"),
            ("setMinimumSupplementaryColumnWidth:", "v@:d"),
            ("maximumSupplementaryColumnWidth", "d@:"),
            ("setMaximumSupplementaryColumnWidth:", "v@:d"),
            ("style", "q@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("showsSecondaryOnlyButton", "B@:"),
            ("setShowsSecondaryOnlyButton:", "v@:B"),
        ],
        "UIPageViewController" => vec![
            ("initWithTransitionStyle:navigationOrientation:options:", "@@:qq@"),
            ("setViewControllers:direction:animated:completion:", "v@:@qB@"),
            ("viewControllers", "@@:"),
            ("dataSource", "@@:"),
            ("setDataSource:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("spineLocation", "q@:"),
            ("setSpineLocation:", "v@:q"),
            ("isDoubleSided", "B@:"),
            ("setDoubleSided:", "v@:B"),
            ("transitionStyle", "q@:"),
            ("navigationOrientation", "q@:"),
            ("gestureRecognizers", "@@:"),
        ],
        "UIAlertController" => vec![
            ("alertControllerWithTitle:message:preferredStyle:", "@@:@:@q"),
            ("initWithTitle:message:preferredStyle:", "@@:@:@q"),
            ("addAction:", "v@:@"),
            ("actions", "@@:"),
            ("preferredStyle", "q@:"),
            ("message", "@@:"),
            ("setMessage:", "v@:@"),
            ("preferredAction", "@@:"),
            ("setPreferredAction:", "v@:@"),
            ("addTextFieldWithConfigurationHandler:", "v@:@"),
            ("textFields", "@@:"),
        ],
        "UIAlertAction" => vec![
            ("actionWithTitle:style:handler:", "@@:@q@"),
            ("initWithTitle:style:handler:", "@@:@q@"),
            ("title", "@@:"),
            ("style", "q@:"),
            ("isEnabled", "B@:"),
            ("setEnabled:", "v@:B"),
            ("image", "@@:"),
            ("setImage:", "v@:@"),
            ("titleTextColor", "@@:"),
            ("setTitleTextColor:", "v@:@"),
        ],
        "UISearchController" => vec![
            ("initWithSearchResultsController:", "@@:@"),
            ("searchBar", "@@:"),
            ("searchResultsController", "@@:"),
            ("isActive", "B@:"),
            ("setActive:", "v@:B"),
            ("searchResultsUpdater", "@@:"),
            ("setSearchResultsUpdater:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("obscuresBackgroundDuringPresentation", "B@:"),
            ("setObscuresBackgroundDuringPresentation:", "v@:B"),
            ("dimsBackgroundDuringPresentation", "B@:"),
            ("setDimsBackgroundDuringPresentation:", "v@:B"),
            ("hidesNavigationBarDuringPresentation", "B@:"),
            ("setHidesNavigationBarDuringPresentation:", "v@:B"),
            ("automaticallyShowsCancelButton", "B@:"),
            ("setAutomaticallyShowsCancelButton:", "v@:B"),
            ("showsSearchResultsButton", "B@:"),
            ("setShowsSearchResultsButton:", "v@:B"),
            ("scopeButtonTitles", "@@:"),
            ("setScopeButtonTitles:", "v@:@"),
            ("selectedScopeButtonIndex", "q@:"),
            ("setSelectedScopeButtonIndex:", "v@:q"),
        ],
        "UIActivityViewController" => vec![
            ("initWithActivityItems:applicationActivities:", "@@:@@"),
            ("excludedActivityTypes", "@@:"),
            ("setExcludedActivityTypes:", "v@:@"),
            ("completionWithItemsHandler", "@@:"),
            ("setCompletionWithItemsHandler:", "v@:@"),
            ("popoverPresentationController", "@@:"),
            ("activityItemsConfiguration", "@@:"),
            ("setActivityItemsConfiguration:", "v@:@"),
        ],
        "UIDocumentPickerViewController" => vec![
            ("initWithDocumentTypes:inMode:", "@@:@q"),
            ("initForOpeningContentTypes:", "@@:@"),
            ("initForOpeningContentTypes:asCopy:", "@@:@B"),
            ("initForExportingURLs:", "@@:@"),
            ("initForExportingURLs:asCopy:", "@@:@B"),
            ("initForMovingURLs:", "@@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("allowsMultipleSelection", "B@:"),
            ("setAllowsMultipleSelection:", "v@:B"),
            ("directoryURL", "@@:"),
            ("setDirectoryURL:", "v@:@"),
            ("shouldShowFileExtensions", "B@:"),
            ("setShouldShowFileExtensions:", "v@:B"),
        ],
        "UIImagePickerController" => vec![
            ("isSourceTypeAvailable:", "B@:q"),
            ("availableMediaTypesForSourceType:", "@@:q"),
            ("isCameraDeviceAvailable:", "B@:q"),
            ("isFlashAvailableForCameraDevice:", "B@:q"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("sourceType", "q@:"),
            ("setSourceType:", "v@:q"),
            ("mediaTypes", "@@:"),
            ("setMediaTypes:", "v@:@"),
            ("allowsEditing", "B@:"),
            ("setAllowsEditing:", "v@:B"),
            ("videoQuality", "q@:"),
            ("setVideoQuality:", "v@:q"),
            ("videoMaximumDuration", "d@:"),
            ("setVideoMaximumDuration:", "v@:d"),
            ("showsCameraControls", "B@:"),
            ("setShowsCameraControls:", "v@:B"),
            ("cameraOverlayView", "@@:"),
            ("setCameraOverlayView:", "v@:@"),
            ("cameraViewTransform", "{CGAffineTransform=dddddd}@:"),
            ("setCameraViewTransform:", "v@:{CGAffineTransform=dddddd}"),
            ("cameraDevice", "q@:"),
            ("setCameraDevice:", "v@:q"),
            ("cameraFlashMode", "q@:"),
            ("setCameraFlashMode:", "v@:q"),
            ("cameraCaptureMode", "q@:"),
            ("setCameraCaptureMode:", "v@:q"),
            ("imageExportPreset", "q@:"),
            ("setImageExportPreset:", "v@:q"),
        ],
        "UITableViewController" => vec![
            ("initWithStyle:", "@@:q"),
            ("tableView", "@@:"),
            ("setTableView:", "v@:@"),
            ("clearsSelectionOnViewWillAppear", "B@:"),
            ("setClearsSelectionOnViewWillAppear:", "v@:B"),
            ("refreshControl", "@@:"),
            ("setRefreshControl:", "v@:@"),
        ],
        "UICollectionViewController" => vec![
            ("initWithCollectionViewLayout:", "@@:@"),
            ("collectionView", "@@:"),
            ("setCollectionView:", "v@:@"),
            ("clearsSelectionOnViewWillAppear", "B@:"),
            ("setClearsSelectionOnViewWillAppear:", "v@:B"),
            ("useLayoutToLayoutNavigationTransitions", "B@:"),
            ("setUseLayoutToLayoutNavigationTransitions:", "v@:B"),
            ("installsStandardGestureForInteractiveMovement", "B@:"),
            ("setInstallsStandardGestureForInteractiveMovement:", "v@:B"),
        ],
        "UINavigationBar" => vec![
            ("items", "@@:"),
            ("setItems:", "v@:@"),
            ("setItems:animated:", "v@:@B"),
            ("topItem", "@@:"),
            ("backItem", "@@:"),
            ("pushNavigationItem:animated:", "v@:@B"),
            ("popNavigationItemAnimated:", "@@:B"),
            ("prefersLargeTitles", "B@:"),
            ("setPrefersLargeTitles:", "v@:B"),
            ("titleTextAttributes", "@@:"),
            ("setTitleTextAttributes:", "v@:@"),
            ("largeTitleTextAttributes", "@@:"),
            ("setLargeTitleTextAttributes:", "v@:@"),
            ("barTintColor", "@@:"),
            ("setBarTintColor:", "v@:@"),
            ("isTranslucent", "B@:"),
            ("setTranslucent:", "v@:B"),
            ("barStyle", "q@:"),
            ("setBarStyle:", "v@:q"),
            ("shadowImage", "@@:"),
            ("setShadowImage:", "v@:@"),
            ("backIndicatorImage", "@@:"),
            ("setBackIndicatorImage:", "v@:@"),
            ("backIndicatorTransitionMaskImage", "@@:"),
            ("setBackIndicatorTransitionMaskImage:", "v@:@"),
            ("backgroundImageForBarMetrics:", "@@:q"),
            ("setBackgroundImage:forBarMetrics:", "v@:@q"),
            ("titleVerticalPositionAdjustmentForBarMetrics:", "d@:q"),
            ("setTitleVerticalPositionAdjustment:forBarMetrics:", "v@:dq"),
            ("standardAppearance", "@@:"),
            ("setStandardAppearance:", "v@:@"),
            ("scrollEdgeAppearance", "@@:"),
            ("setScrollEdgeAppearance:", "v@:@"),
            ("compactAppearance", "@@:"),
            ("setCompactAppearance:", "v@:@"),
            ("compactScrollEdgeAppearance", "@@:"),
            ("setCompactScrollEdgeAppearance:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("sizeThatFits:", "{CGSize=dd}@:{CGSize=dd}"),
        ],
        "UITabBar" => vec![
            ("items", "@@:"),
            ("setItems:", "v@:@"),
            ("setItems:animated:", "v@:@B"),
            ("selectedItem", "@@:"),
            ("setSelectedItem:", "v@:@"),
            ("tintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("barTintColor", "@@:"),
            ("setBarTintColor:", "v@:@"),
            ("unselectedItemTintColor", "@@:"),
            ("setUnselectedItemTintColor:", "v@:@"),
            ("isTranslucent", "B@:"),
            ("setTranslucent:", "v@:B"),
            ("barStyle", "q@:"),
            ("setBarStyle:", "v@:q"),
            ("backgroundImage", "@@:"),
            ("setBackgroundImage:", "v@:@"),
            ("shadowImage", "@@:"),
            ("setShadowImage:", "v@:@"),
            ("selectionIndicatorImage", "@@:"),
            ("setSelectionIndicatorImage:", "v@:@"),
            ("itemPositioning", "q@:"),
            ("setItemPositioning:", "v@:q"),
            ("itemWidth", "d@:"),
            ("setItemWidth:", "v@:d"),
            ("itemSpacing", "d@:"),
            ("setItemSpacing:", "v@:d"),
            ("standardAppearance", "@@:"),
            ("setStandardAppearance:", "v@:@"),
            ("scrollEdgeAppearance", "@@:"),
            ("setScrollEdgeAppearance:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("beginCustomizingItems:", "v@:@"),
            ("endCustomizingAnimated:", "B@:B"),
            ("isCustomizing", "B@:"),
            ("sizeThatFits:", "{CGSize=dd}@:{CGSize=dd}"),
        ],
        "UIToolbar" => vec![
            ("items", "@@:"),
            ("setItems:", "v@:@"),
            ("setItems:animated:", "v@:@B"),
            ("tintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("barTintColor", "@@:"),
            ("setBarTintColor:", "v@:@"),
            ("isTranslucent", "B@:"),
            ("setTranslucent:", "v@:B"),
            ("barStyle", "q@:"),
            ("setBarStyle:", "v@:q"),
            ("backgroundImageForToolbarPosition:barMetrics:", "@@:qq"),
            ("setBackgroundImage:forToolbarPosition:barMetrics:", "v@:@qq"),
            ("shadowImageForToolbarPosition:", "@@:q"),
            ("setShadowImage:forToolbarPosition:", "v@:@q"),
            ("standardAppearance", "@@:"),
            ("setStandardAppearance:", "v@:@"),
            ("scrollEdgeAppearance", "@@:"),
            ("setScrollEdgeAppearance:", "v@:@"),
            ("compactAppearance", "@@:"),
            ("setCompactAppearance:", "v@:@"),
            ("compactScrollEdgeAppearance", "@@:"),
            ("setCompactScrollEdgeAppearance:", "v@:@"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("sizeThatFits:", "{CGSize=dd}@:{CGSize=dd}"),
        ],
        "UINavigationItem" => vec![
            ("initWithTitle:", "@@:@"),
            ("title", "@@:"),
            ("setTitle:", "v@:@"),
            ("titleView", "@@:"),
            ("setTitleView:", "v@:@"),
            ("prompt", "@@:"),
            ("setPrompt:", "v@:@"),
            ("backButtonTitle", "@@:"),
            ("setBackButtonTitle:", "v@:@"),
            ("backBarButtonItem", "@@:"),
            ("setBackBarButtonItem:", "v@:@"),
            ("leftBarButtonItem", "@@:"),
            ("setLeftBarButtonItem:", "v@:@"),
            ("setLeftBarButtonItem:animated:", "v@:@B"),
            ("rightBarButtonItem", "@@:"),
            ("setRightBarButtonItem:", "v@:@"),
            ("setRightBarButtonItem:animated:", "v@:@B"),
            ("leftBarButtonItems", "@@:"),
            ("setLeftBarButtonItems:", "v@:@"),
            ("setLeftBarButtonItems:animated:", "v@:@B"),
            ("rightBarButtonItems", "@@:"),
            ("setRightBarButtonItems:", "v@:@"),
            ("setRightBarButtonItems:animated:", "v@:@B"),
            ("leftItemsSupplementBackButton", "B@:"),
            ("setLeftItemsSupplementBackButton:", "v@:B"),
            ("hidesBackButton", "B@:"),
            ("setHidesBackButton:", "v@:B"),
            ("setHidesBackButton:animated:", "v@:BB"),
            ("largeTitleDisplayMode", "q@:"),
            ("setLargeTitleDisplayMode:", "v@:q"),
            ("searchController", "@@:"),
            ("setSearchController:", "v@:@"),
            ("hidesSearchBarWhenScrolling", "B@:"),
            ("setHidesSearchBarWhenScrolling:", "v@:B"),
            ("style", "q@:"),
            ("setStyle:", "v@:q"),
            ("titleMenuProvider", "@@:"),
            ("setTitleMenuProvider:", "v@:@"),
            ("compactAppearance", "@@:"),
            ("setCompactAppearance:", "v@:@"),
            ("standardAppearance", "@@:"),
            ("setStandardAppearance:", "v@:@"),
            ("scrollEdgeAppearance", "@@:"),
            ("setScrollEdgeAppearance:", "v@:@"),
        ],
        "UIBarItem" => vec![
            ("title", "@@:"),
            ("setTitle:", "v@:@"),
            ("image", "@@:"),
            ("setImage:", "v@:@"),
            ("isEnabled", "B@:"),
            ("setEnabled:", "v@:B"),
            ("tag", "q@:"),
            ("setTag:", "v@:q"),
            ("isSelected", "B@:"),
            ("setSelected:", "v@:B"),
            ("isHidden", "B@:"),
            ("setHidden:", "v@:B"),
            ("badgeValue", "@@:"),
            ("setBadgeValue:", "v@:@"),
            ("accessibilityLabel", "@@:"),
            ("setAccessibilityLabel:", "v@:@"),
        ],
        "UIBarButtonItem" => vec![
            ("initWithTitle:style:target:action:", "@@:@q@@"),
            ("initWithImage:style:target:action:", "@@:@q@@"),
            ("initWithImage:landscapeImagePhone:style:target:action:", "@@:@@q@@"),
            ("initWithBarButtonSystemItem:target:action:", "@@:q@@"),
            ("initWithCustomView:", "@@:@"),
            ("initWithPrimaryAction:", "@@:@"),
            ("initWithMenu:", "@@:@"),
            ("style", "q@:"),
            ("setStyle:", "v@:q"),
            ("systemItem", "q@:"),
            ("target", "@@:"),
            ("setTarget:", "v@:@"),
            ("action", "@@:"),
            ("setAction:", "v@:@"),
            ("landscapeImagePhone", "@@:"),
            ("setLandscapeImagePhone:", "v@:@"),
            ("customView", "@@:"),
            ("setCustomView:", "v@:@"),
            ("width", "d@:"),
            ("setWidth:", "v@:d"),
            ("tintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("possibleTitles", "@@:"),
            ("setPossibleTitles:", "v@:@"),
            ("menu", "@@:"),
            ("setMenu:", "v@:@"),
            ("primaryAction", "@@:"),
            ("setPrimaryAction:", "v@:@"),
            ("changesSelectionAsPrimaryAction", "B@:"),
            ("setChangesSelectionAsPrimaryAction:", "v@:B"),
            ("setTitleTextAttributes:forState:", "v@:@q"),
            ("titleTextAttributesForState:", "@@:q"),
            ("setBackgroundImage:forState:barMetrics:", "v@:@qq"),
            ("backgroundImageForState:barMetrics:", "@@:qq"),
        ],
        "UITabBarItem" => vec![
            ("initWithTitle:image:selectedImage:", "@@:@@@"),
            ("initWithTabBarSystemItem:tag:", "@@:qq"),
            ("selectedImage", "@@:"),
            ("setSelectedImage:", "v@:@"),
            ("badgeColor", "@@:"),
            ("setBadgeColor:", "v@:@"),
            ("badgeTextAttributes", "@@:"),
            ("setBadgeTextAttributes:", "v@:@"),
            ("titlePositionAdjustment", "{UIOffset=dd}@:"),
            ("setTitlePositionAdjustment:", "v@:{UIOffset=dd}"),
            ("imageInsets", "{UIEdgeInsets=dddd}@:"),
            ("setImageInsets:", "v@:{UIEdgeInsets=dddd}"),
            ("landscapeImagePhone", "@@:"),
            ("setLandscapeImagePhone:", "v@:@"),
            ("landscapeImagePhoneInsets", "{UIEdgeInsets=dddd}@:"),
            ("setLandscapeImagePhoneInsets:", "v@:{UIEdgeInsets=dddd}"),
            ("scrollEdgeAppearance", "@@:"),
            ("setScrollEdgeAppearance:", "v@:@"),
            ("standardAppearance", "@@:"),
            ("setStandardAppearance:", "v@:@"),
            ("setTitleTextAttributes:forState:", "v@:@q"),
            ("titleTextAttributesForState:", "@@:q"),
        ],
        "UIBarAppearance" => vec![
            ("configureWithDefaultBackground", "v@:"),
            ("configureWithOpaqueBackground", "v@:"),
            ("configureWithTransparentBackground", "v@:"),
            ("backgroundColor", "@@:"),
            ("setBackgroundColor:", "v@:@"),
            ("backgroundEffect", "@@:"),
            ("setBackgroundEffect:", "v@:@"),
            ("backgroundImage", "@@:"),
            ("setBackgroundImage:", "v@:@"),
            ("backgroundImageContentMode", "q@:"),
            ("setBackgroundImageContentMode:", "v@:q"),
            ("shadowColor", "@@:"),
            ("setShadowColor:", "v@:@"),
            ("shadowImage", "@@:"),
            ("setShadowImage:", "v@:@"),
            ("initWithBarAppearance:", "@@:@"),
        ],
        "UINavigationBarAppearance" => vec![
            ("initWithNavigationBarAppearance:", "@@:@"),
            ("titleTextAttributes", "@@:"),
            ("setTitleTextAttributes:", "v@:@"),
            ("largeTitleTextAttributes", "@@:"),
            ("setLargeTitleTextAttributes:", "v@:@"),
            ("buttonAppearance", "@@:"),
            ("setButtonAppearance:", "v@:@"),
            ("backButtonAppearance", "@@:"),
            ("setBackButtonAppearance:", "v@:@"),
            ("doneButtonAppearance", "@@:"),
            ("setDoneButtonAppearance:", "v@:@"),
        ],
        "UITabBarAppearance" => vec![
            ("initWithTabBarAppearance:", "@@:@"),
            ("stackedLayoutAppearance", "@@:"),
            ("setStackedLayoutAppearance:", "v@:@"),
            ("inlineLayoutAppearance", "@@:"),
            ("setInlineLayoutAppearance:", "v@:@"),
            ("compactInlineLayoutAppearance", "@@:"),
            ("setCompactInlineLayoutAppearance:", "v@:@"),
            ("selectionIndicatorImage", "@@:"),
            ("setSelectionIndicatorImage:", "v@:@"),
            ("selectionIndicatorTintColor", "@@:"),
            ("setSelectionIndicatorTintColor:", "v@:@"),
        ],
        "UIToolbarAppearance" => vec![
            ("initWithToolbarAppearance:", "@@:@"),
            ("buttonAppearance", "@@:"),
            ("setButtonAppearance:", "v@:@"),
            ("doneButtonAppearance", "@@:"),
            ("setDoneButtonAppearance:", "v@:@"),
        ],
        "UIBarButtonItemAppearance" => vec![
            ("initWithBarButtonItemAppearance:", "@@:@"),
            ("normal", "@@:"),
            ("setNormal:", "v@:@"),
            ("highlighted", "@@:"),
            ("setHighlighted:", "v@:@"),
            ("disabled", "@@:"),
            ("setDisabled:", "v@:@"),
            ("focused", "@@:"),
            ("setFocused:", "v@:@"),
        ],
        "UIBarButtonItemStateAppearance" => vec![
            ("initWithBarButtonItemStateAppearance:", "@@:@"),
            ("titleTextAttributes", "@@:"),
            ("setTitleTextAttributes:", "v@:@"),
            ("backgroundImage", "@@:"),
            ("setBackgroundImage:", "v@:@"),
        ],
        "UITabBarItemAppearance" => vec![
            ("initWithTabBarItemAppearance:", "@@:@"),
            ("normal", "@@:"),
            ("setNormal:", "v@:@"),
            ("selected", "@@:"),
            ("setSelected:", "v@:@"),
            ("disabled", "@@:"),
            ("setDisabled:", "v@:@"),
            ("focused", "@@:"),
            ("setFocused:", "v@:@"),
        ],
        "UITabBarItemStateAppearance" => vec![
            ("initWithTabBarItemStateAppearance:", "@@:@"),
            ("titleTextAttributes", "@@:"),
            ("setTitleTextAttributes:", "v@:@"),
            ("iconColor", "@@:"),
            ("setIconColor:", "v@:@"),
            ("badgeTextAttributes", "@@:"),
            ("setBadgeTextAttributes:", "v@:@"),
            ("badgeBackgroundColor", "@@:"),
            ("setBadgeBackgroundColor:", "v@:@"),
        ],
        "UIPopoverPresentationController" => vec![
            ("initWithPresentedViewController:presentingViewController:", "@@:@@"),
            ("presentedViewController", "@@:"),
            ("presentingViewController", "@@:"),
            ("sourceView", "@@:"),
            ("setSourceView:", "v@:@"),
            ("sourceRect", "{CGRect={CGPoint=dd}{CGSize=dd}}@:"),
            ("setSourceRect:", "v@:{CGRect={CGPoint=dd}{CGSize=dd}}"),
            ("barButtonItem", "@@:"),
            ("setBarButtonItem:", "v@:@"),
            ("permittedArrowDirections", "Q@:"),
            ("setPermittedArrowDirections:", "v@:Q"),
            ("arrowDirection", "Q@:"),
            ("delegate", "@@:"),
            ("setDelegate:", "v@:@"),
            ("passthroughViews", "@@:"),
            ("setPassthroughViews:", "v@:@"),
            ("backgroundColor", "@@:"),
            ("setBackgroundColor:", "v@:@"),
            ("popoverLayoutMargins", "{UIEdgeInsets=dddd}@:"),
            ("setPopoverLayoutMargins:", "v@:{UIEdgeInsets=dddd}"),
            ("canOverlapSourceViewRect", "B@:"),
            ("setCanOverlapSourceViewRect:", "v@:B"),
            ("popoverBackgroundViewClass", "@@:"),
            ("setPopoverBackgroundViewClass:", "v@:@"),
        ],
        "UISheetPresentationController" => vec![
            ("detents", "@@:"),
            ("setDetents:", "v@:@"),
            ("selectedDetentIdentifier", "@@:"),
            ("setSelectedDetentIdentifier:", "v@:@"),
            ("largestUndimmedDetentIdentifier", "@@:"),
            ("setLargestUndimmedDetentIdentifier:", "v@:@"),
            ("prefersGrabberVisible", "B@:"),
            ("setPrefersGrabberVisible:", "v@:B"),
            ("prefersScrollingExpandsWhenScrolledToEdge", "B@:"),
            ("setPrefersScrollingExpandsWhenScrolledToEdge:", "v@:B"),
            ("widthFollowsPreferredContentSizeWhenEdgeAttached", "B@:"),
            ("setWidthFollowsPreferredContentSizeWhenEdgeAttached:", "v@:B"),
            ("preferredCornerRadius", "d@:"),
            ("setPreferredCornerRadius:", "v@:d"),
            ("animateChanges:", "v@:@"),
            ("presentedViewController", "@@:"),
            ("presentingViewController", "@@:"),
        ],
        "UISheetPresentationControllerDetent" => vec![
            ("mediumDetent", "@@:"),
            ("largeDetent", "@@:"),
            ("customDetentWithIdentifier:resolver:", "@@:@:@"),
            ("identifier", "@@:"),
        ],
        "UIPresentationController" => vec![
            ("presentedViewController", "@@:"),
            ("presentingViewController", "@@:"),
        ],
        "UIViewController" => vec![
            ("sheetPresentationController", "@@:"),
            ("presentationController", "@@:"),
            ("toolbarItems", "@@:"),
            ("transitioningDelegate", "@@:"),
            ("setTransitioningDelegate:", "v@:@"),
            ("searchItem", "@@:"),
            ("setSearchItem:", "v@:@"),
        ],
        _ => Vec::new(),
    }
}
