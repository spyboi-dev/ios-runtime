//! Wave 2 controls: UIControl, UIButton, scroll views,
//! tables, collections, text input, search, and pickers.

use crate::wave2::*;
#[allow(unused_imports)]
use crate::*;
use coregraphics::{CGColor, CGFont, CGPoint, CGRect, CGSize};
use std::collections::HashMap;

/// Argument accessors with defaults, over the core `arg`
/// helpers: a missing or mistyped argument yields the zero
/// value rather than an error, matching how the pre-Wave-2
/// dispatcher treated malformed calls.
pub(crate) mod carg {
    use super::*;

    pub fn bool(args: &[DispatchArg], i: usize) -> bool {
        arg::bool_at(args, i, "").unwrap_or(false)
    }
    pub fn int(args: &[DispatchArg], i: usize) -> i64 {
        arg::int_at(args, i, "").unwrap_or(0)
    }
    pub fn float(args: &[DispatchArg], i: usize) -> f64 {
        match args.get(i) {
            Some(DispatchArg::Date(d)) => *d,
            _ => arg::number_at(args, i, "").unwrap_or(0.0),
        }
    }
    pub fn text(args: &[DispatchArg], i: usize) -> String {
        arg::text_at(args, i, "").unwrap_or_default()
    }
    pub fn object(args: &[DispatchArg], i: usize) -> u64 {
        arg::object_at(args, i, "").unwrap_or(0)
    }
    pub fn objects(args: &[DispatchArg], i: usize) -> Vec<u64> {
        arg::objects_at(args, i, "").unwrap_or_default()
    }
    pub fn texts(args: &[DispatchArg], i: usize) -> Vec<String> {
        arg::texts_at(args, i, "").unwrap_or_default()
    }
    pub fn point(args: &[DispatchArg], i: usize) -> CGPoint {
        arg::point_at(args, i, "").unwrap_or(CGPoint::new(0.0, 0.0))
    }
    pub fn size(args: &[DispatchArg], i: usize) -> CGSize {
        arg::size_at(args, i, "").unwrap_or(CGSize::new(0.0, 0.0))
    }
    pub fn rect(args: &[DispatchArg], i: usize) -> CGRect {
        arg::rect_at(args, i, "").unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
    }
    pub fn insets(args: &[DispatchArg], i: usize) -> (f32, f32, f32, f32) {
        arg::insets_at(args, i, "").unwrap_or((0.0, 0.0, 0.0, 0.0))
    }
    pub fn range(args: &[DispatchArg], i: usize) -> (usize, usize) {
        let (l, n) = arg::range_at(args, i, "").unwrap_or((0, 0));
        (l as usize, n as usize)
    }
    pub fn attributed(args: &[DispatchArg], i: usize) -> Vec<AttrRun> {
        arg::attributed_at(args, i, "").unwrap_or_default()
    }
    pub fn attrs(args: &[DispatchArg], i: usize) -> Vec<(String, AttrValue)> {
        arg::attrs_at(args, i, "").unwrap_or_default()
    }
    pub fn transform(args: &[DispatchArg], i: usize) -> [f64; 6] {
        arg::transform_at(args, i, "").unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }
    pub fn index_path(args: &[DispatchArg], i: usize) -> (usize, usize) {
        let (s, r) = arg::index_path_at(args, i, "").unwrap_or((0, 0));
        (s.max(0) as usize, r.max(0) as usize)
    }
    pub fn index_paths(rt: &UIKitRuntime, args: &[DispatchArg], i: usize) -> Vec<(usize, usize)> {
        objects(args, i)
            .iter()
            .filter_map(|h| rt.wave2.index_paths.get(h).copied())
            .collect()
    }
}

pub fn dv_int(v: i64) -> DispatchValue {
    DispatchValue::Int(v as u64)
}

pub fn dv_insets(v: (f32, f32, f32, f32)) -> DispatchValue {
    DispatchValue::Insets(v.0, v.1, v.2, v.3)
}

/// A rectangle in (x, y, width, height) form.
#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn dv_rect(r: RectF) -> DispatchValue {
    DispatchValue::Rect(CGRect::new(r.x, r.y, r.w, r.h))
}

pub fn rectf_of(r: CGRect) -> RectF {
    RectF { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height }
}

pub fn cgrect_of(r: RectF) -> CGRect {
    CGRect::new(r.x, r.y, r.w, r.h)
}

pub fn new_view(rt: &mut UIKitRuntime, class: &str) -> ViewId {
    rt.alloc_view(class).unwrap_or(ViewId(0))
}

/// Resolve a host object handle to a view, when it is one.
pub fn vid(rt: &UIKitRuntime, handle: u64) -> Option<ViewId> {
    let id = ViewId(handle as u32);
    if handle != 0 && rt.views.contains_key(&id) {
        Some(id)
    } else {
        None
    }
}

pub fn view_frame(rt: &UIKitRuntime, id: ViewId) -> CGRect {
    rt.views.get(&id).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
}

pub fn view_class(rt: &UIKitRuntime, id: ViewId) -> String {
    rt.views.get(&id).map(|v| v.class_name.clone()).unwrap_or_default()
}

pub fn view_bounds(rt: &UIKitRuntime, id: ViewId) -> CGRect {
    rt.views.get(&id).map(|v| v.bounds()).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0))
}

pub fn view_subviews(rt: &UIKitRuntime, id: ViewId) -> Vec<ViewId> {
    rt.views.get(&id).map(|v| v.subviews.clone()).unwrap_or_default()
}

pub fn set_view_frame(rt: &mut UIKitRuntime, id: ViewId, frame: CGRect) {
    if let Some(v) = rt.views.get_mut(&id) {
        v.set_frame(frame);
    }
}

pub fn set_view_background(rt: &mut UIKitRuntime, id: ViewId, color: Option<CGColor>) {
    if let Some(v) = rt.views.get_mut(&id) {
        v.background_color = color;
    }
}

pub fn set_view_hidden(rt: &mut UIKitRuntime, id: ViewId, hidden: bool) {
    if let Some(v) = rt.views.get_mut(&id) {
        v.hidden = hidden;
    }
}

pub fn add_subview(rt: &mut UIKitRuntime, parent: ViewId, child: ViewId, index: usize) {
    let _ = rt.insert_subview(parent, child, index as i64);
}

pub fn scroll_offset(rt: &UIKitRuntime, id: ViewId) -> CGPoint {
    rt.scroll_views.get(&id).map(|s| s.content_offset).unwrap_or(CGPoint::new(0.0, 0.0))
}

pub fn scroll_content_size(rt: &UIKitRuntime, id: ViewId) -> CGSize {
    rt.scroll_views.get(&id).map(|s| s.content_size).unwrap_or(CGSize::new(0.0, 0.0))
}

pub fn set_scroll_offset(rt: &mut UIKitRuntime, id: ViewId, offset: CGPoint) {
    let viewport = view_frame(rt, id).size;
    if let Some(s) = rt.scroll_views.get_mut(&id) {
        s.set_content_offset(offset, viewport);
    }
}

pub fn scroll_rect_visible(rt: &mut UIKitRuntime, id: ViewId, rect: CGRect) {
    let viewport = view_frame(rt, id).size;
    if let Some(s) = rt.scroll_views.get_mut(&id) {
        s.scroll_rect_to_visible(rect, viewport);
    }
}

pub fn set_scroll_content_size(rt: &mut UIKitRuntime, id: ViewId, size: CGSize) {
    if let Some(s) = rt.scroll_views.get_mut(&id) {
        s.content_size = size;
    }
}

/// Register an NSIndexPath value, returning its host handle.
pub fn make_index_path(rt: &mut UIKitRuntime, section: usize, item: usize) -> u64 {
    let handle = rt.alloc_aux("NSIndexPath");
    rt.wave2.index_paths.insert(handle, (section, item));
    handle
}

pub fn image_point_size(rt: &UIKitRuntime, handle: u64) -> CGSize {
    match rt.wave2.images.get(&handle) {
        Some(state) => {
            let scale = if state.scale > 0.0 { state.scale } else { 1.0 };
            CGSize::new(
                state.image.width as f32 / scale,
                state.image.height as f32 / scale,
            )
        }
        None => CGSize::new(0.0, 0.0),
    }
}

pub fn plain_runs(text: &str) -> Vec<AttrRun> {
    vec![AttrRun {
        text: text.to_string(),
        font: None,
        color: None,
    }]
}

pub fn char_substring(text: &str, start: usize, len: usize) -> String {
    text.chars().skip(start).take(len).collect()
}

pub fn declared_methods(class: &str) -> Vec<(&'static str, &'static str)> {
    match class {
        "UIControl" => vec![
            ("isEnabled", "B@:"),
            ("setEnabled:", "v@:B"),
            ("isSelected", "B@:"),
            ("setSelected:", "v@:B"),
            ("isHighlighted", "B@:"),
            ("setHighlighted:", "v@:B"),
            ("state", "Q@:"),
            ("contentHorizontalAlignment", "q@:"),
            ("setContentHorizontalAlignment:", "v@:q"),
            ("contentVerticalAlignment", "q@:"),
            ("setContentVerticalAlignment:", "v@:q"),
            ("addTarget:action:forControlEvents:", "v@:@:Q"),
            ("removeTarget:action:forControlEvents:", "v@:@:Q"),
            ("allTargets", "@@:"),
            ("allControlEvents", "Q@:"),
            ("actionsForTarget:forControlEvent:", "@@:@@"),
            ("sendAction:to:forEvent:", "v@::@@"),
            ("sendActionsForControlEvents:", "v@:Q"),
            ("addAction:forControlEvents:", "v@:@Q"),
            ("removeAction:forControlEvents:", "v@:@Q"),
            ("removeActionWithIdentifier:forControlEvents:", "v@:@Q"),
            ("enumerateEventHandlers:", "v@:@"),
            ("isTracking", "B@:"),
            ("isTouchInside", "B@:"),
            ("beginTrackingWithTouch:withEvent:", "B@:@@"),
            ("continueTrackingWithTouch:withEvent:", "B@:@@"),
            ("endTrackingWithTouch:withEvent:", "v@:@@"),
            ("cancelTrackingWithEvent:", "v@:@"),
            ("addInteraction:", "v@:@"),
            ("pointerStyleForInteraction:", "@@:@"),
            ("menuAttachmentPointForInteraction:", "{CGPoint}@:@"),
            ("menuForInteraction:", "@@:@"),
        ],
        "UIButton" => vec![
            ("buttonWithType:", "@@:q"),
            ("buttonWithType:primaryAction:", "@@:q@"),
            ("initWithFrame:", "@@:{CGRect}"),
            ("buttonType", "q@:"),
            ("setTitle:forState:", "v@:@Q"),
            ("titleForState:", "@@:Q"),
            ("currentTitle", "@@:"),
            ("setTitleColor:forState:", "v@:@Q"),
            ("titleColorForState:", "@@:Q"),
            ("currentTitleColor", "@@:"),
            ("setTitleShadowColor:forState:", "v@:@Q"),
            ("titleShadowColorForState:", "@@:Q"),
            ("currentTitleShadowColor", "@@:"),
            ("setImage:forState:", "v@:@Q"),
            ("imageForState:", "@@:Q"),
            ("currentImage", "@@:"),
            ("setBackgroundImage:forState:", "v@:@Q"),
            ("backgroundImageForState:", "@@:Q"),
            ("currentBackgroundImage", "@@:"),
            ("setAttributedTitle:forState:", "v@:@Q"),
            ("attributedTitleForState:", "@@:Q"),
            ("currentAttributedTitle", "@@:"),
            ("titleLabel", "@@:"),
            ("imageView", "@@:"),
            ("setContentEdgeInsets:", "v@:{UIEdgeInsets}"),
            ("contentEdgeInsets", "{UIEdgeInsets}@:"),
            ("setTitleEdgeInsets:", "v@:{UIEdgeInsets}"),
            ("titleEdgeInsets", "{UIEdgeInsets}@:"),
            ("setImageEdgeInsets:", "v@:{UIEdgeInsets}"),
            ("imageEdgeInsets", "{UIEdgeInsets}@:"),
            ("setAdjustsImageWhenHighlighted:", "v@:B"),
            ("adjustsImageWhenHighlighted", "B@:"),
            ("setAdjustsImageWhenDisabled:", "v@:B"),
            ("adjustsImageWhenDisabled", "B@:"),
            ("setShowsTouchWhenHighlighted:", "v@:B"),
            ("showsTouchWhenHighlighted", "B@:"),
            ("setReversesTitleShadowWhenHighlighted:", "v@:B"),
            ("reversesTitleShadowWhenHighlighted", "B@:"),
            ("setConfiguration:", "v@:@"),
            ("configuration", "@@:"),
            ("setMenu:", "v@:@"),
            ("menu", "@@:"),
            ("setShowsMenuAsPrimaryAction:", "v@:B"),
            ("showsMenuAsPrimaryAction", "B@:"),
            ("setChangesSelectionAsPrimaryAction:", "v@:B"),
            ("changesSelectionAsPrimaryAction", "B@:"),
            ("contentRectForBounds:", "{CGRect}@:{CGRect}"),
            ("titleRectForContentRect:", "{CGRect}@:{CGRect}"),
            ("imageRectForContentRect:", "{CGRect}@:{CGRect}"),
            ("setBackgroundColor:", "v@:@"),
            ("updateConfiguration", "v@:"),
            ("setPreferredSymbolConfiguration:forImageInState:", "v@:@Q"),
            ("preferredSymbolConfigurationForImageInState:", "@@:Q"),
            ("setPrimaryAction:", "v@:@"),
            ("primaryAction", "@@:"),
            ("setIsPointerInteractionEnabled:", "v@:B"),
            ("isPointerInteractionEnabled", "B@:"),
        ],
        "UIScrollView" => vec![
            ("setContentOffset:", "v@:{CGPoint}"),
            ("setContentOffset:animated:", "v@:{CGPoint}B"),
            ("contentOffset", "{CGPoint}@:"),
            ("setContentSize:", "v@:{CGSize}"),
            ("contentSize", "{CGSize}@:"),
            ("setContentInset:", "v@:{UIEdgeInsets}"),
            ("contentInset", "{UIEdgeInsets}@:"),
            ("adjustedContentInset", "{UIEdgeInsets}@:"),
            ("setDirectionalContentInsets:", "v@:{NSDirectionalEdgeInsets}"),
            ("directionalContentInsets", "{NSDirectionalEdgeInsets}@:"),
            ("setScrollIndicatorInsets:", "v@:{UIEdgeInsets}"),
            ("scrollIndicatorInsets", "{UIEdgeInsets}@:"),
            ("setVerticalScrollIndicatorInsets:", "v@:{UIEdgeInsets}"),
            ("verticalScrollIndicatorInsets", "{UIEdgeInsets}@:"),
            ("setHorizontalScrollIndicatorInsets:", "v@:{UIEdgeInsets}"),
            ("horizontalScrollIndicatorInsets", "{UIEdgeInsets}@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setBounces:", "v@:B"),
            ("bounces", "B@:"),
            ("setAlwaysBounceVertical:", "v@:B"),
            ("alwaysBounceVertical", "B@:"),
            ("setAlwaysBounceHorizontal:", "v@:B"),
            ("alwaysBounceHorizontal", "B@:"),
            ("setPagingEnabled:", "v@:B"),
            ("isPagingEnabled", "B@:"),
            ("setScrollEnabled:", "v@:B"),
            ("isScrollEnabled", "B@:"),
            ("setShowsVerticalScrollIndicator:", "v@:B"),
            ("showsVerticalScrollIndicator", "B@:"),
            ("setShowsHorizontalScrollIndicator:", "v@:B"),
            ("showsHorizontalScrollIndicator", "B@:"),
            ("setIndicatorStyle:", "v@:q"),
            ("indicatorStyle", "q@:"),
            ("setDecelerationRate:", "v@:d"),
            ("decelerationRate", "d@:"),
            ("setDirectionalLockEnabled:", "v@:B"),
            ("isDirectionalLockEnabled", "B@:"),
            ("setDelaysContentTouches:", "v@:B"),
            ("delaysContentTouches", "B@:"),
            ("setCanCancelContentTouches:", "v@:B"),
            ("canCancelContentTouches", "B@:"),
            ("isTracking", "B@:"),
            ("isDragging", "B@:"),
            ("isDecelerating", "B@:"),
            ("isZooming", "B@:"),
            ("isZoomBouncing", "B@:"),
            ("setZoomScale:", "v@:d"),
            ("setZoomScale:animated:", "v@:dB"),
            ("zoomScale", "d@:"),
            ("setMinimumZoomScale:", "v@:d"),
            ("minimumZoomScale", "d@:"),
            ("setMaximumZoomScale:", "v@:d"),
            ("maximumZoomScale", "d@:"),
            ("setBouncesZoom:", "v@:B"),
            ("bouncesZoom", "B@:"),
            ("zoomToRect:animated:", "v@:{CGRect}B"),
            ("scrollRectToVisible:animated:", "v@:{CGRect}B"),
            ("scrollsToTop", "B@:"),
            ("setScrollsToTop:", "v@:B"),
            ("panGestureRecognizer", "@@:"),
            ("pinchGestureRecognizer", "@@:"),
            ("flashScrollIndicators", "v@:"),
            ("setKeyboardDismissMode:", "v@:q"),
            ("keyboardDismissMode", "q@:"),
            ("setRefreshControl:", "v@:@"),
            ("refreshControl", "@@:"),
            ("setContentInsetAdjustmentBehavior:", "v@:q"),
            ("contentInsetAdjustmentBehavior", "q@:"),
            ("setAutomaticallyAdjustsScrollIndicatorInsets:", "v@:B"),
            ("automaticallyAdjustsScrollIndicatorInsets", "B@:"),
            ("adjustedContentInsetDidChange", "v@:"),
            ("setIndexDisplayMode:", "v@:q"),
            ("indexDisplayMode", "q@:"),
            ("setIndexBackgroundColor:", "v@:@"),
            ("indexBackgroundColor", "@@:"),
            ("setIndexTrackingBackgroundColor:", "v@:@"),
            ("indexTrackingBackgroundColor", "@@:"),
            ("touchesShouldBegin:withEvent:inContentView:", "B@:@@@"),
            ("touchesShouldCancelInContentView:", "B@:@"),
        ],
        "UITableView" => vec![
            ("initWithFrame:style:", "@@:{CGRect}q"),
            ("initWithFrame:", "@@:{CGRect}"),
            ("style", "q@:"),
            ("setDataSource:", "v@:@"),
            ("dataSource", "@@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setPrefetchDataSource:", "v@:@"),
            ("prefetchDataSource", "@@:"),
            ("setIsPrefetchingEnabled:", "v@:B"),
            ("isPrefetchingEnabled", "B@:"),
            ("registerClass:forCellReuseIdentifier:", "v@:#@"),
            ("registerNib:forCellReuseIdentifier:", "v@:@@"),
            ("registerClass:forHeaderFooterViewReuseIdentifier:", "v@:#@"),
            ("registerNib:forHeaderFooterViewReuseIdentifier:", "v@:@@"),
            ("dequeueReusableCellWithIdentifier:", "@@:@"),
            ("dequeueReusableCellWithIdentifier:forIndexPath:", "@@:@@"),
            ("dequeueReusableHeaderFooterViewWithIdentifier:", "@@:@"),
            ("reloadData", "v@:"),
            ("numberOfSections", "q@:"),
            ("numberOfRowsInSection:", "q@:q"),
            ("rectForSection:", "{CGRect}@:q"),
            ("rectForHeaderInSection:", "{CGRect}@:q"),
            ("rectForFooterInSection:", "{CGRect}@:q"),
            ("rectForRowAtIndexPath:", "{CGRect}@:@"),
            ("indexPathForRowAtPoint:", "@@:{CGPoint}"),
            ("indexPathForCell:", "@@:@"),
            ("indexPathsForRowsInRect:", "@@:{CGRect}"),
            ("cellForRowAtIndexPath:", "@@:@"),
            ("visibleCells", "@@:"),
            ("indexPathsForVisibleRows", "@@:"),
            ("headerViewForSection:", "@@:q"),
            ("footerViewForSection:", "@@:q"),
            ("scrollToRowAtIndexPath:atScrollPosition:animated:", "v@:@qB"),
            ("scrollToNearestSelectedRowAtScrollPosition:animated:", "v@:qB"),
            ("beginUpdates", "v@:"),
            ("endUpdates", "v@:"),
            ("insertSections:withRowAnimation:", "v@:@q"),
            ("deleteSections:withRowAnimation:", "v@:@q"),
            ("reloadSections:withRowAnimation:", "v@:@q"),
            ("moveSection:toSection:", "v@:qq"),
            ("insertRowsAtIndexPaths:withRowAnimation:", "v@:@q"),
            ("deleteRowsAtIndexPaths:withRowAnimation:", "v@:@q"),
            ("reloadRowsAtIndexPaths:withRowAnimation:", "v@:@q"),
            ("moveRowAtIndexPath:toIndexPath:", "v@:@@"),
            ("performBatchUpdates:completion:", "v@:@@"),
            ("indexPathForSelectedRow", "@@:"),
            ("indexPathsForSelectedRows", "@@:"),
            ("selectRowAtIndexPath:animated:scrollPosition:", "v@:@Bq"),
            ("deselectRowAtIndexPath:animated:", "v@:@B"),
            ("setAllowsSelection:", "v@:B"),
            ("allowsSelection", "B@:"),
            ("setAllowsMultipleSelection:", "v@:B"),
            ("allowsMultipleSelection", "B@:"),
            ("setAllowsSelectionDuringEditing:", "v@:B"),
            ("allowsSelectionDuringEditing", "B@:"),
            ("setAllowsMultipleSelectionDuringEditing:", "v@:B"),
            ("allowsMultipleSelectionDuringEditing", "B@:"),
            ("setEditing:animated:", "v@:BB"),
            ("setEditing:", "v@:B"),
            ("isEditing", "B@:"),
            ("setSeparatorStyle:", "v@:q"),
            ("separatorStyle", "q@:"),
            ("setSeparatorColor:", "v@:@"),
            ("separatorColor", "@@:"),
            ("setSeparatorInset:", "v@:{UIEdgeInsets}"),
            ("separatorInset", "{UIEdgeInsets}@:"),
            ("setSeparatorEffect:", "v@:@"),
            ("separatorEffect", "@@:"),
            ("setRowHeight:", "v@:d"),
            ("rowHeight", "d@:"),
            ("setEstimatedRowHeight:", "v@:d"),
            ("estimatedRowHeight", "d@:"),
            ("setSectionHeaderHeight:", "v@:d"),
            ("sectionHeaderHeight", "d@:"),
            ("setSectionFooterHeight:", "v@:d"),
            ("sectionFooterHeight", "d@:"),
            ("setEstimatedSectionHeaderHeight:", "v@:d"),
            ("estimatedSectionHeaderHeight", "d@:"),
            ("setEstimatedSectionFooterHeight:", "v@:d"),
            ("estimatedSectionFooterHeight", "d@:"),
            ("setTableHeaderView:", "v@:@"),
            ("tableHeaderView", "@@:"),
            ("setTableFooterView:", "v@:@"),
            ("tableFooterView", "@@:"),
            ("setBackgroundView:", "v@:@"),
            ("backgroundView", "@@:"),
            ("setSectionIndexMinimumDisplayRowCount:", "v@:q"),
            ("sectionIndexMinimumDisplayRowCount", "q@:"),
            ("setSectionIndexColor:", "v@:@"),
            ("sectionIndexColor", "@@:"),
            ("setSectionIndexBackgroundColor:", "v@:@"),
            ("sectionIndexBackgroundColor", "@@:"),
            ("setSectionIndexTrackingBackgroundColor:", "v@:@"),
            ("sectionIndexTrackingBackgroundColor", "@@:"),
            ("reloadSectionIndexTitles", "v@:"),
            ("setCellLayoutMarginsFollowReadableWidth:", "v@:B"),
            ("cellLayoutMarginsFollowReadableWidth", "B@:"),
            ("setInsetsContentViewsToSafeArea:", "v@:B"),
            ("insetsContentViewsToSafeArea", "B@:"),
            ("setRemembersLastFocusedIndexPath:", "v@:B"),
            ("remembersLastFocusedIndexPath", "B@:"),
            ("setSelectionFollowsFocus:", "v@:B"),
            ("selectionFollowsFocus", "B@:"),
            ("setDragInteractionEnabled:", "v@:B"),
            ("dragInteractionEnabled", "B@:"),
            ("setDragDelegate:", "v@:@"),
            ("dragDelegate", "@@:"),
            ("setDropDelegate:", "v@:@"),
            ("dropDelegate", "@@:"),
            ("hasActiveDrag", "B@:"),
            ("hasActiveDrop", "B@:"),
            ("beginInteractiveMovementForItemAtIndexPath:", "B@:@"),
            ("updateInteractiveMovementTargetPosition:", "v@:{CGPoint}"),
            ("endInteractiveMovement", "v@:"),
            ("cancelInteractiveMovement", "v@:"),
        ],
        "UITableViewCell" => vec![
            ("initWithStyle:reuseIdentifier:", "@@:q@"),
            ("initWithCoder:", "@@:@"),
            ("reuseIdentifier", "@@:"),
            ("prepareForReuse", "v@:"),
            ("contentView", "@@:"),
            ("textLabel", "@@:"),
            ("detailTextLabel", "@@:"),
            ("imageView", "@@:"),
            ("backgroundView", "@@:"),
            ("setBackgroundView:", "v@:@"),
            ("selectedBackgroundView", "@@:"),
            ("setSelectedBackgroundView:", "v@:@"),
            ("multipleSelectionBackgroundView", "@@:"),
            ("setMultipleSelectionBackgroundView:", "v@:@"),
            ("accessoryType", "q@:"),
            ("setAccessoryType:", "v@:q"),
            ("accessoryView", "@@:"),
            ("setAccessoryView:", "v@:@"),
            ("editingAccessoryType", "q@:"),
            ("setEditingAccessoryType:", "v@:q"),
            ("editingAccessoryView", "@@:"),
            ("setEditingAccessoryView:", "v@:@"),
            ("selectionStyle", "q@:"),
            ("setSelectionStyle:", "v@:q"),
            ("isSelected", "B@:"),
            ("setSelected:", "v@:B"),
            ("setSelected:animated:", "v@:BB"),
            ("isHighlighted", "B@:"),
            ("setHighlighted:", "v@:B"),
            ("setHighlighted:animated:", "v@:BB"),
            ("isEditing", "B@:"),
            ("setEditing:animated:", "v@:BB"),
            ("showsReorderControl", "B@:"),
            ("setShowsReorderControl:", "v@:B"),
            ("shouldIndentWhileEditing", "B@:"),
            ("setShouldIndentWhileEditing:", "v@:B"),
            ("indentationLevel", "q@:"),
            ("setIndentationLevel:", "v@:q"),
            ("indentationWidth", "d@:"),
            ("setIndentationWidth:", "v@:d"),
            ("separatorInset", "{UIEdgeInsets}@:"),
            ("setSeparatorInset:", "v@:{UIEdgeInsets}"),
            ("focusStyle", "q@:"),
            ("setFocusStyle:", "v@:q"),
            ("defaultContentConfiguration", "@@:"),
            ("setContentConfiguration:", "v@:@"),
            ("contentConfiguration", "@@:"),
            ("setBackgroundConfiguration:", "v@:@"),
            ("backgroundConfiguration", "@@:"),
            ("updateConfigurationUsingState:", "v@:@"),
            ("configurationState", "@@:"),
            ("setAutomaticallyUpdatesContentConfiguration:", "v@:B"),
            ("automaticallyUpdatesContentConfiguration", "B@:"),
            ("setAutomaticallyUpdatesBackgroundConfiguration:", "v@:B"),
            ("automaticallyUpdatesBackgroundConfiguration", "B@:"),
            ("updateConfiguration", "v@:"),
            ("willTransitionToState:", "v@:Q"),
            ("didTransitionToState:", "v@:Q"),
        ],
        "UICollectionView" => vec![
            ("initWithFrame:collectionViewLayout:", "@@:{CGRect}@"),
            ("collectionViewLayout", "@@:"),
            ("setCollectionViewLayout:", "v@:@"),
            ("setCollectionViewLayout:animated:", "v@:@B"),
            ("setCollectionViewLayout:animated:completion:", "v@:@B@"),
            ("setDataSource:", "v@:@"),
            ("dataSource", "@@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setPrefetchDataSource:", "v@:@"),
            ("prefetchDataSource", "@@:"),
            ("setIsPrefetchingEnabled:", "v@:B"),
            ("isPrefetchingEnabled", "B@:"),
            ("registerClass:forCellWithReuseIdentifier:", "v@:#@"),
            ("registerNib:forCellWithReuseIdentifier:", "v@:@@"),
            ("registerClass:forSupplementaryViewOfKind:withReuseIdentifier:", "v@:#@@"),
            ("registerNib:forSupplementaryViewOfKind:withReuseIdentifier:", "v@:@@@"),
            ("dequeueReusableCellWithReuseIdentifier:forIndexPath:", "@@:@@"),
            ("dequeueReusableSupplementaryViewOfKind:withReuseIdentifier:forIndexPath:", "@@:@@@"),
            ("reloadData", "v@:"),
            ("numberOfSections", "q@:"),
            ("numberOfItemsInSection:", "q@:q"),
            ("layoutAttributesForItemAtIndexPath:", "@@:@"),
            ("layoutAttributesForSupplementaryElementOfKind:atIndexPath:", "@@:@@"),
            ("indexPathForItemAtPoint:", "@@:{CGPoint}"),
            ("indexPathForCell:", "@@:@"),
            ("cellForItemAtIndexPath:", "@@:@"),
            ("visibleCells", "@@:"),
            ("indexPathsForVisibleItems", "@@:"),
            ("supplementaryViewForElementKind:atIndexPath:", "@@:@@"),
            ("visibleSupplementaryViewsOfKind:", "@@:@"),
            ("indexPathsForVisibleSupplementaryElementsOfKind:", "@@:@"),
            ("scrollToItemAtIndexPath:atScrollPosition:animated:", "v@:@QB"),
            ("insertSections:", "v@:@"),
            ("deleteSections:", "v@:@"),
            ("reloadSections:", "v@:@"),
            ("moveSection:toSection:", "v@:qq"),
            ("insertItemsAtIndexPaths:", "v@:@"),
            ("deleteItemsAtIndexPaths:", "v@:@"),
            ("reloadItemsAtIndexPaths:", "v@:@"),
            ("moveItemAtIndexPath:toIndexPath:", "v@:@@"),
            ("performBatchUpdates:completion:", "v@:@@"),
            ("performBatchUpdates:completion:mode:", "v@:@@Q"),
            ("reconfigureItemsAtIndexPaths:", "v@:@"),
            ("setAllowsSelection:", "v@:B"),
            ("allowsSelection", "B@:"),
            ("setAllowsMultipleSelection:", "v@:B"),
            ("allowsMultipleSelection", "B@:"),
            ("indexPathsForSelectedItems", "@@:"),
            ("selectItemAtIndexPath:animated:scrollPosition:", "v@:@BQ"),
            ("deselectItemAtIndexPath:animated:", "v@:@B"),
            ("setBackgroundView:", "v@:@"),
            ("backgroundView", "@@:"),
            ("setRemembersLastFocusedIndexPath:", "v@:B"),
            ("remembersLastFocusedIndexPath", "B@:"),
            ("setSelectionFollowsFocus:", "v@:B"),
            ("selectionFollowsFocus", "B@:"),
            ("setDragInteractionEnabled:", "v@:B"),
            ("dragInteractionEnabled", "B@:"),
            ("setDragDelegate:", "v@:@"),
            ("dragDelegate", "@@:"),
            ("setDropDelegate:", "v@:@"),
            ("dropDelegate", "@@:"),
            ("hasActiveDrag", "B@:"),
            ("hasActiveDrop", "B@:"),
            ("beginInteractiveMovementForItemAtIndexPath:", "B@:@"),
            ("updateInteractiveMovementTargetPosition:", "v@:{CGPoint}"),
            ("endInteractiveMovement", "v@:"),
            ("cancelInteractiveMovement", "v@:"),
            ("startInteractiveTransitionToCollectionViewLayout:completion:", "@@:@@"),
            ("finishInteractiveTransition", "v@:"),
            ("cancelInteractiveTransition", "v@:"),
        ],
        "UICollectionReusableView" => vec![
            ("initWithFrame:", "@@:{CGRect}"),
            ("prepareForReuse", "v@:"),
            ("applyLayoutAttributes:", "v@:@"),
            ("preferredLayoutAttributesFittingAttributes:", "@@:@"),
            ("willDisplaySupplementaryView:", "v@:@"),
            ("didEndDisplayingSupplementaryView:", "v@:@"),
        ],
        "UICollectionViewCell" => vec![
            ("initWithFrame:", "@@:{CGRect}"),
            ("prepareForReuse", "v@:"),
            ("contentView", "@@:"),
            ("backgroundView", "@@:"),
            ("setBackgroundView:", "v@:@"),
            ("selectedBackgroundView", "@@:"),
            ("setSelectedBackgroundView:", "v@:@"),
            ("isSelected", "B@:"),
            ("setSelected:", "v@:B"),
            ("isHighlighted", "B@:"),
            ("setHighlighted:", "v@:B"),
            ("defaultContentConfiguration", "@@:"),
            ("setContentConfiguration:", "v@:@"),
            ("contentConfiguration", "@@:"),
            ("setBackgroundConfiguration:", "v@:@"),
            ("backgroundConfiguration", "@@:"),
            ("updateConfigurationUsingState:", "v@:@"),
            ("configurationState", "@@:"),
            ("setAutomaticallyUpdatesContentConfiguration:", "v@:B"),
            ("automaticallyUpdatesContentConfiguration", "B@:"),
            ("setAutomaticallyUpdatesBackgroundConfiguration:", "v@:B"),
            ("automaticallyUpdatesBackgroundConfiguration", "B@:"),
            ("updateConfiguration", "v@:"),
        ],
        "UICollectionViewLayout" => vec![
            ("collectionView", "@@:"),
            ("prepareLayout", "v@:"),
            ("collectionViewContentSize", "{CGSize}@:"),
            ("layoutAttributesForElementsInRect:", "@@:{CGRect}"),
            ("layoutAttributesForItemAtIndexPath:", "@@:@"),
            ("layoutAttributesForSupplementaryViewOfKind:atIndexPath:", "@@:@@"),
            ("layoutAttributesForDecorationViewOfKind:atIndexPath:", "@@:@@"),
            ("shouldInvalidateLayoutForBoundsChange:", "B@:{CGRect}"),
            ("invalidationContextForBoundsChange:", "@@:{CGRect}"),
            ("shouldInvalidateLayoutForPreferredLayoutAttributes:withOriginalAttributes:", "B@:@@"),
            ("invalidationContextForPreferredLayoutAttributes:withOriginalAttributes:", "@@:@@"),
            ("invalidateLayout", "v@:"),
            ("invalidateLayoutWithContext:", "v@:@"),
            ("prepareForCollectionViewUpdates:", "v@:@"),
            ("finalizeCollectionViewUpdates", "v@:"),
            ("prepareForAnimatedBoundsChange:", "v@:{CGRect}"),
            ("finalizeAnimatedBoundsChange", "v@:"),
            ("prepareForTransitionToLayout:", "v@:@"),
            ("prepareForTransitionFromLayout:", "v@:@"),
            ("finalizeLayoutTransition", "v@:"),
            ("targetContentOffsetForProposedContentOffset:", "{CGPoint}@:{CGPoint}"),
            ("targetContentOffsetForProposedContentOffset:withScrollingVelocity:", "{CGPoint}@:{CGPoint}{CGPoint}"),
            ("targetIndexPathForInteractivelyMovingItem:", "@@:@"),
            ("targetIndexPathForInteractivelyMovingItem:withPosition:", "@@:@{CGPoint}"),
            ("layoutAttributesForInteractivelyMovingItemAtIndexPath:withTargetPosition:", "@@:@{CGPoint}"),
            ("invalidationContextForInteractivelyMovingItems:withTargetPosition:previousIndexPaths:previousPosition:", "@@:@@{CGPoint}@{CGPoint}"),
            ("invalidationContextForEndingInteractiveMovementOfItemsToFinalIndexPaths:previousIndexPaths:movementCancelled:", "@@:@@B"),
            ("initialLayoutAttributesForAppearingItemAtIndexPath:", "@@:@"),
            ("finalLayoutAttributesForDisappearingItemAtIndexPath:", "@@:@"),
            ("initialLayoutAttributesForAppearingSupplementaryElementOfKind:atIndexPath:", "@@:@@"),
            ("finalLayoutAttributesForDisappearingSupplementaryElementOfKind:atIndexPath:", "@@:@@"),
            ("initialLayoutAttributesForAppearingDecorationElementOfKind:atIndexPath:", "@@:@@"),
            ("finalLayoutAttributesForDisappearingDecorationElementOfKind:atIndexPath:", "@@:@@"),
            ("registerClass:forDecorationViewOfKind:", "v@:#@"),
            ("registerNib:forDecorationViewOfKind:", "v@:@@"),
            ("invalidationContextClass", "#@:"),
            ("layoutAttributesClass", "#@:"),
        ],
        "UICollectionViewFlowLayout" => vec![
            ("setScrollDirection:", "v@:q"),
            ("scrollDirection", "q@:"),
            ("setMinimumLineSpacing:", "v@:d"),
            ("minimumLineSpacing", "d@:"),
            ("setMinimumInteritemSpacing:", "v@:d"),
            ("minimumInteritemSpacing", "d@:"),
            ("setItemSize:", "v@:{CGSize}"),
            ("itemSize", "{CGSize}@:"),
            ("setEstimatedItemSize:", "v@:{CGSize}"),
            ("estimatedItemSize", "{CGSize}@:"),
            ("setSectionInset:", "v@:{UIEdgeInsets}"),
            ("sectionInset", "{UIEdgeInsets}@:"),
            ("setHeaderReferenceSize:", "v@:{CGSize}"),
            ("headerReferenceSize", "{CGSize}@:"),
            ("setFooterReferenceSize:", "v@:{CGSize}"),
            ("footerReferenceSize", "{CGSize}@:"),
            ("setSectionHeadersPinToVisibleBounds:", "v@:B"),
            ("sectionHeadersPinToVisibleBounds", "B@:"),
            ("setSectionFootersPinToVisibleBounds:", "v@:B"),
            ("sectionFootersPinToVisibleBounds", "B@:"),
            ("setSectionInsetReference:", "v@:q"),
            ("sectionInsetReference", "q@:"),
        ],
        "UICollectionViewLayoutAttributes" => vec![
            ("layoutAttributesForCellWithIndexPath:", "@@:@"),
            ("layoutAttributesForSupplementaryViewOfKind:withIndexPath:", "@@:@@"),
            ("layoutAttributesForDecorationViewOfKind:withIndexPath:", "@@:@@"),
            ("indexPath", "@@:"),
            ("setIndexPath:", "v@:@"),
            ("frame", "{CGRect}@:"),
            ("setFrame:", "v@:{CGRect}"),
            ("center", "{CGPoint}@:"),
            ("setCenter:", "v@:{CGPoint}"),
            ("size", "{CGSize}@:"),
            ("setSize:", "v@:{CGSize}"),
            ("bounds", "{CGRect}@:"),
            ("setBounds:", "v@:{CGRect}"),
            ("transform", "{CGAffineTransform}@:"),
            ("setTransform:", "v@:{CGAffineTransform}"),
            ("transform3D", "{CATransform3D}@:"),
            ("setTransform3D:", "v@:{CATransform3D}"),
            ("alpha", "d@:"),
            ("setAlpha:", "v@:d"),
            ("zIndex", "q@:"),
            ("setZIndex:", "v@:q"),
            ("isHidden", "B@:"),
            ("setHidden:", "v@:B"),
            ("representedElementKind", "@@:"),
            ("setRepresentedElementKind:", "v@:@"),
            ("representedElementCategory", "q@:"),
            ("setRepresentedElementCategory:", "v@:q"),
            ("isEqual:", "B@:@"),
            ("copyWithZone:", "@@:^v"),
        ],
        "UICollectionViewLayoutInvalidationContext" => vec![
            ("invalidateEverything", "B@:"),
            ("invalidateDataSourceCounts", "B@:"),
            ("invalidatedItemIndexPaths", "@@:"),
            ("invalidatedSupplementaryIndexPaths", "@@:"),
            ("invalidatedDecorationIndexPaths", "@@:"),
            ("invalidateItemsAtIndexPaths:", "v@:@"),
            ("invalidateSupplementaryElementsOfKind:atIndexPaths:", "v@:@@"),
            ("invalidateDecorationElementsOfKind:atIndexPaths:", "v@:@@"),
            ("contentOffsetAdjustment", "{CGPoint}@:"),
            ("setContentOffsetAdjustment:", "v@:{CGPoint}"),
            ("contentSizeAdjustment", "{CGSize}@:"),
            ("setContentSizeAdjustment:", "v@:{CGSize}"),
            ("setInvalidateDataSourceCounts:", "v@:B"),
            ("setInvalidateEverything:", "v@:B"),
        ],
        "UITextField" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setAttributedText:", "v@:@"),
            ("attributedText", "@@:"),
            ("setPlaceholder:", "v@:@"),
            ("placeholder", "@@:"),
            ("setAttributedPlaceholder:", "v@:@"),
            ("attributedPlaceholder", "@@:"),
            ("setFont:", "v@:@"),
            ("font", "@@:"),
            ("setTextColor:", "v@:@"),
            ("textColor", "@@:"),
            ("setTextAlignment:", "v@:q"),
            ("textAlignment", "q@:"),
            ("setBorderStyle:", "v@:q"),
            ("borderStyle", "q@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("isEditing", "B@:"),
            ("setClearButtonMode:", "v@:q"),
            ("clearButtonMode", "q@:"),
            ("setLeftView:", "v@:@"),
            ("leftView", "@@:"),
            ("setLeftViewMode:", "v@:q"),
            ("leftViewMode", "q@:"),
            ("setRightView:", "v@:@"),
            ("rightView", "@@:"),
            ("setRightViewMode:", "v@:q"),
            ("rightViewMode", "q@:"),
            ("setClearsOnBeginEditing:", "v@:B"),
            ("clearsOnBeginEditing", "B@:"),
            ("setAdjustsFontSizeToFitWidth:", "v@:B"),
            ("adjustsFontSizeToFitWidth", "B@:"),
            ("setMinimumFontSize:", "v@:d"),
            ("minimumFontSize", "d@:"),
            ("setAllowsEditingTextAttributes:", "v@:B"),
            ("allowsEditingTextAttributes", "B@:"),
            ("setTypingAttributes:", "v@:@"),
            ("typingAttributes", "@@:"),
            ("setKeyboardType:", "v@:q"),
            ("keyboardType", "q@:"),
            ("setKeyboardAppearance:", "v@:q"),
            ("keyboardAppearance", "q@:"),
            ("setReturnKeyType:", "v@:q"),
            ("returnKeyType", "q@:"),
            ("setAutocapitalizationType:", "v@:q"),
            ("autocapitalizationType", "q@:"),
            ("setAutocorrectionType:", "v@:q"),
            ("autocorrectionType", "q@:"),
            ("setSpellCheckingType:", "v@:q"),
            ("spellCheckingType", "q@:"),
            ("setSecureTextEntry:", "v@:B"),
            ("isSecureTextEntry", "B@:"),
            ("setTextContentType:", "v@:@"),
            ("textContentType", "@@:"),
            ("setEnablesReturnKeyAutomatically:", "v@:B"),
            ("enablesReturnKeyAutomatically", "B@:"),
            ("setInputView:", "v@:@"),
            ("inputView", "@@:"),
            ("setInputAccessoryView:", "v@:@"),
            ("inputAccessoryView", "@@:"),
            ("selectedTextRange", "@@:"),
            ("setSelectedTextRange:", "v@:@"),
            ("markedTextRange", "@@:"),
            ("beginningOfDocument", "@@:"),
            ("endOfDocument", "@@:"),
            ("textRangeFromPosition:toPosition:", "@@:@@"),
            ("positionFromPosition:offset:", "@@:@q"),
            ("positionFromPosition:inDirection:offset:", "@@:@qq"),
            ("comparePosition:toPosition:", "q@:@@"),
            ("offsetFromPosition:toPosition:", "q@:@@"),
            ("positionWithinRange:farthestInDirection:", "@@:@@"),
            ("characterRangeByExtendingPosition:inDirection:", "@@:@@"),
            ("textInRange:", "@@:@"),
            ("replaceRange:withText:", "v@:@@"),
            ("hasText", "B@:"),
            ("insertText:", "v@:@"),
            ("deleteBackward", "v@:"),
            ("clearButtonRectForBounds:", "{CGRect}@:{CGRect}"),
            ("textRectForBounds:", "{CGRect}@:{CGRect}"),
            ("placeholderRectForBounds:", "{CGRect}@:{CGRect}"),
            ("editingRectForBounds:", "{CGRect}@:{CGRect}"),
            ("leftViewRectForBounds:", "{CGRect}@:{CGRect}"),
            ("rightViewRectForBounds:", "{CGRect}@:{CGRect}"),
            ("drawTextInRect:", "v@:{CGRect}"),
            ("drawPlaceholderInRect:", "v@:{CGRect}"),
        ],
        "UITextView" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setAttributedText:", "v@:@"),
            ("attributedText", "@@:"),
            ("setFont:", "v@:@"),
            ("font", "@@:"),
            ("setTextColor:", "v@:@"),
            ("textColor", "@@:"),
            ("setTextAlignment:", "v@:q"),
            ("textAlignment", "q@:"),
            ("setSelectedRange:", "v@:{NSRange}"),
            ("selectedRange", "{NSRange}@:"),
            ("setEditable:", "v@:B"),
            ("isEditable", "B@:"),
            ("setSelectable:", "v@:B"),
            ("isSelectable", "B@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setDataDetectorTypes:", "v@:Q"),
            ("dataDetectorTypes", "Q@:"),
            ("setLinkTextAttributes:", "v@:@"),
            ("linkTextAttributes", "@@:"),
            ("setTypingAttributes:", "v@:@"),
            ("typingAttributes", "@@:"),
            ("setTextContainerInset:", "v@:{UIEdgeInsets}"),
            ("textContainerInset", "{UIEdgeInsets}@:"),
            ("setAllowsEditingTextAttributes:", "v@:B"),
            ("allowsEditingTextAttributes", "B@:"),
            ("setClearsOnInsertion:", "v@:B"),
            ("clearsOnInsertion", "B@:"),
            ("scrollRangeToVisible:", "v@:{NSRange}"),
            ("textContainer", "@@:"),
            ("layoutManager", "@@:"),
            ("textStorage", "@@:"),
            ("textLayoutManager", "@@:"),
            ("textContentStorage", "@@:"),
            ("selectedTextRange", "@@:"),
            ("setSelectedTextRange:", "v@:@"),
            ("markedTextRange", "@@:"),
            ("beginningOfDocument", "@@:"),
            ("endOfDocument", "@@:"),
            ("textRangeFromPosition:toPosition:", "@@:@@"),
            ("positionFromPosition:offset:", "@@:@q"),
            ("positionFromPosition:inDirection:offset:", "@@:@qq"),
            ("comparePosition:toPosition:", "q@:@@"),
            ("offsetFromPosition:toPosition:", "q@:@@"),
            ("positionWithinRange:farthestInDirection:", "@@:@@"),
            ("characterRangeByExtendingPosition:inDirection:", "@@:@@"),
            ("textInRange:", "@@:@"),
            ("replaceRange:withText:", "v@:@@"),
            ("hasText", "B@:"),
            ("insertText:", "v@:@"),
            ("deleteBackward", "v@:"),
            ("setKeyboardType:", "v@:q"),
            ("keyboardType", "q@:"),
            ("setKeyboardAppearance:", "v@:q"),
            ("keyboardAppearance", "q@:"),
            ("setReturnKeyType:", "v@:q"),
            ("returnKeyType", "q@:"),
            ("setAutocapitalizationType:", "v@:q"),
            ("autocapitalizationType", "q@:"),
            ("setAutocorrectionType:", "v@:q"),
            ("autocorrectionType", "q@:"),
            ("setSpellCheckingType:", "v@:q"),
            ("spellCheckingType", "q@:"),
            ("setSecureTextEntry:", "v@:B"),
            ("isSecureTextEntry", "B@:"),
            ("setTextContentType:", "v@:@"),
            ("textContentType", "@@:"),
            ("setEnablesReturnKeyAutomatically:", "v@:B"),
            ("enablesReturnKeyAutomatically", "B@:"),
            ("setInputView:", "v@:@"),
            ("inputView", "@@:"),
            ("setInputAccessoryView:", "v@:@"),
            ("inputAccessoryView", "@@:"),
            ("initWithFrame:textContainer:", "@@:{CGRect}@"),
            ("setUsesStandardTextScaling:", "v@:B"),
            ("usesStandardTextScaling", "B@:"),
            ("setSizingRule:", "v@:q"),
            ("sizingRule", "q@:"),
            ("setMaximumContentSizeCategory:", "v@:@"),
            ("maximumContentSizeCategory", "@@:"),
            ("setMinimumContentSizeCategory:", "v@:@"),
            ("minimumContentSizeCategory", "@@:"),
        ],
        "UITextRange" => vec![
            ("isEmpty", "B@:"),
            ("start", "@@:"),
            ("end", "@@:"),
        ],
        "UITextPosition" => vec![],
        "UISearchBar" => vec![
            ("setText:", "v@:@"),
            ("text", "@@:"),
            ("setPlaceholder:", "v@:@"),
            ("placeholder", "@@:"),
            ("setPrompt:", "v@:@"),
            ("prompt", "@@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setBarStyle:", "v@:q"),
            ("barStyle", "q@:"),
            ("setBarTintColor:", "v@:@"),
            ("barTintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
            ("setShowsCancelButton:", "v@:B"),
            ("showsCancelButton", "B@:"),
            ("setShowsCancelButton:animated:", "v@:BB"),
            ("setShowsBookmarkButton:", "v@:B"),
            ("showsBookmarkButton", "B@:"),
            ("setShowsScopeBar:", "v@:B"),
            ("showsScopeBar", "B@:"),
            ("setScopeButtonTitles:", "v@:@"),
            ("scopeButtonTitles", "@@:"),
            ("setSelectedScopeButtonIndex:", "v@:q"),
            ("selectedScopeButtonIndex", "q@:"),
            ("setShowsSearchResultsButton:", "v@:B"),
            ("showsSearchResultsButton", "B@:"),
            ("setSearchResultsButtonSelected:", "v@:B"),
            ("isSearchResultsButtonSelected", "B@:"),
            ("searchTextField", "@@:"),
            ("searchFieldBackgroundPositionAdjustment", "{UIOffset}@:"),
            ("setSearchFieldBackgroundPositionAdjustment:", "v@:{UIOffset}"),
            ("searchTextPositionAdjustment", "{UIOffset}@:"),
            ("setSearchTextPositionAdjustment:", "v@:{UIOffset}"),
            ("setSearchFieldBackgroundImage:forState:", "v@:@Q"),
            ("searchFieldBackgroundImageForState:", "@@:Q"),
            ("setBackgroundImage:", "v@:@"),
            ("backgroundImage", "@@:"),
            ("setBackgroundImage:forBarPosition:barMetrics:", "v@:@qq"),
            ("backgroundImageForBarPosition:barMetrics:", "@@:qq"),
            ("setScopeBarBackgroundImage:", "v@:@"),
            ("scopeBarBackgroundImage", "@@:"),
            ("setTranslucent:", "v@:B"),
            ("isTranslucent", "B@:"),
            ("setSearchBarStyle:", "v@:q"),
            ("searchBarStyle", "q@:"),
            ("setImage:forSearchBarIcon:state:", "v@:@qQ"),
            ("imageForSearchBarIcon:state:", "@@:qQ"),
            ("setPositionAdjustment:forSearchBarIcon:", "v@:{UIOffset}q"),
            ("positionAdjustmentForSearchBarIcon:", "{UIOffset}@:q"),
            ("setScopeBarButtonTitleTextAttributes:forState:", "v@:@Q"),
            ("scopeBarButtonTitleTextAttributesForState:", "@@:Q"),
            ("setScopeBarButtonBackgroundImage:forState:", "v@:@Q"),
            ("scopeBarButtonBackgroundImageForState:", "@@:Q"),
            ("setScopeBarButtonDividerImage:forLeftSegmentState:rightSegmentState:", "v@:@QQ"),
            ("scopeBarButtonDividerImageForLeftSegmentState:rightSegmentState:", "@@:QQ"),
            ("setAutocapitalizationType:", "v@:q"),
            ("autocapitalizationType", "q@:"),
            ("setAutocorrectionType:", "v@:q"),
            ("autocorrectionType", "q@:"),
            ("setSpellCheckingType:", "v@:q"),
            ("spellCheckingType", "q@:"),
            ("setKeyboardType:", "v@:q"),
            ("keyboardType", "q@:"),
            ("setReturnKeyType:", "v@:q"),
            ("returnKeyType", "q@:"),
            ("setEnablesReturnKeyAutomatically:", "v@:B"),
            ("enablesReturnKeyAutomatically", "B@:"),
            ("setKeyboardAppearance:", "v@:q"),
            ("keyboardAppearance", "q@:"),
            ("setSearchTextFieldBackgroundColor:", "v@:@"),
            ("searchTextFieldBackgroundColor", "@@:"),
        ],
        "UISegmentedControl" => vec![
            ("initWithItems:", "@@:@"),
            ("insertSegmentWithTitle:atIndex:animated:", "v@:@@B"),
            ("insertSegmentWithImage:atIndex:animated:", "v@:@@B"),
            ("removeSegmentAtIndex:animated:", "v@:qB"),
            ("removeAllSegments", "v@:"),
            ("numberOfSegments", "q@:"),
            ("setTitle:forSegmentAtIndex:", "v@:@q"),
            ("titleForSegmentAtIndex:", "@@:q"),
            ("setImage:forSegmentAtIndex:", "v@:@q"),
            ("imageForSegmentAtIndex:", "@@:q"),
            ("setWidth:forSegmentAtIndex:", "v@:dq"),
            ("widthForSegmentAtIndex:", "d@:q"),
            ("setContentOffset:forSegmentAtIndex:", "v@:{CGSize}q"),
            ("contentOffsetForSegmentAtIndex:", "{CGSize}@:q"),
            ("setEnabled:forSegmentAtIndex:", "v@:Bq"),
            ("isEnabledForSegmentAtIndex:", "B@:q"),
            ("setSelectedSegmentIndex:", "v@:q"),
            ("selectedSegmentIndex", "q@:"),
            ("setMomentary:", "v@:B"),
            ("isMomentary", "B@:"),
            ("setApportionsSegmentWidthsByContent:", "v@:B"),
            ("apportionsSegmentWidthsByContent", "B@:"),
            ("setBackgroundImage:forState:barMetrics:", "v@:@Qq"),
            ("backgroundImageForState:barMetrics:", "@@:Qq"),
            ("setDividerImage:forLeftSegmentState:rightSegmentState:barMetrics:", "v@:@QQq"),
            ("dividerImageForLeftSegmentState:rightSegmentState:barMetrics:", "@@:QQq"),
            ("setTitleTextAttributes:forState:", "v@:@Q"),
            ("titleTextAttributesForState:", "@@:Q"),
            ("setContentPositionAdjustment:forSegmentType:barMetrics:", "v@:{UIOffset}qq"),
            ("contentPositionAdjustmentForSegmentType:barMetrics:", "{UIOffset}@:qq"),
            ("setSelectedSegmentTintColor:", "v@:@"),
            ("selectedSegmentTintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
        ],
        "UISlider" => vec![
            ("setValue:", "v@:f"),
            ("value", "f@:"),
            ("setValue:animated:", "v@:fB"),
            ("setMinimumValue:", "v@:f"),
            ("minimumValue", "f@:"),
            ("setMaximumValue:", "v@:f"),
            ("maximumValue", "f@:"),
            ("setContinuous:", "v@:B"),
            ("isContinuous", "B@:"),
            ("setMinimumValueImage:", "v@:@"),
            ("minimumValueImage", "@@:"),
            ("setMaximumValueImage:", "v@:@"),
            ("maximumValueImage", "@@:"),
            ("setMinimumTrackTintColor:", "v@:@"),
            ("minimumTrackTintColor", "@@:"),
            ("setMaximumTrackTintColor:", "v@:@"),
            ("maximumTrackTintColor", "@@:"),
            ("setThumbTintColor:", "v@:@"),
            ("thumbTintColor", "@@:"),
            ("setMinimumTrackImage:forState:", "v@:@Q"),
            ("minimumTrackImageForState:", "@@:Q"),
            ("setMaximumTrackImage:forState:", "v@:@Q"),
            ("maximumTrackImageForState:", "@@:Q"),
            ("setThumbImage:forState:", "v@:@Q"),
            ("thumbImageForState:", "@@:Q"),
            ("currentMinimumTrackImage", "@@:"),
            ("currentMaximumTrackImage", "@@:"),
            ("currentThumbImage", "@@:"),
            ("trackRectForBounds:", "{CGRect}@:{CGRect}"),
            ("thumbRectForBounds:trackRect:value:", "{CGRect}@:{CGRect}{CGRect}f"),
            ("minimumValueImageRectForBounds:", "{CGRect}@:{CGRect}"),
            ("maximumValueImageRectForBounds:", "{CGRect}@:{CGRect}"),
            ("setIsTrackingEnabled:", "v@:B"),
            ("isTrackingEnabled", "B@:"),
        ],
        "UISwitch" => vec![
            ("initWithFrame:", "@@:{CGRect}"),
            ("setOn:", "v@:B"),
            ("isOn", "B@:"),
            ("setOn:animated:", "v@:BB"),
            ("setOnTintColor:", "v@:@"),
            ("onTintColor", "@@:"),
            ("setThumbTintColor:", "v@:@"),
            ("thumbTintColor", "@@:"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
            ("setOnImage:", "v@:@"),
            ("onImage", "@@:"),
            ("setOffImage:", "v@:@"),
            ("offImage", "@@:"),
            ("setPreferredStyle:", "v@:q"),
            ("preferredStyle", "q@:"),
        ],
        "UIStepper" => vec![
            ("setValue:", "v@:d"),
            ("value", "d@:"),
            ("setMinimumValue:", "v@:d"),
            ("minimumValue", "d@:"),
            ("setMaximumValue:", "v@:d"),
            ("maximumValue", "d@:"),
            ("setStepValue:", "v@:d"),
            ("stepValue", "d@:"),
            ("setWraps:", "v@:B"),
            ("wraps", "B@:"),
            ("setAutorepeat:", "v@:B"),
            ("autorepeat", "B@:"),
            ("setContinuous:", "v@:B"),
            ("isContinuous", "B@:"),
            ("setIncrementImage:forState:", "v@:@Q"),
            ("incrementImageForState:", "@@:Q"),
            ("setDecrementImage:forState:", "v@:@Q"),
            ("decrementImageForState:", "@@:Q"),
            ("setBackgroundImage:forState:", "v@:@Q"),
            ("backgroundImageForState:", "@@:Q"),
            ("setDividerImage:forLeftSegmentState:rightSegmentState:", "v@:@QQ"),
            ("dividerImageForLeftSegmentState:rightSegmentState:", "@@:QQ"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
        ],
        "UIPageControl" => vec![
            ("setNumberOfPages:", "v@:q"),
            ("numberOfPages", "q@:"),
            ("setCurrentPage:", "v@:q"),
            ("currentPage", "q@:"),
            ("setHidesForSinglePage:", "v@:B"),
            ("hidesForSinglePage", "B@:"),
            ("setPageIndicatorTintColor:", "v@:@"),
            ("pageIndicatorTintColor", "@@:"),
            ("setCurrentPageIndicatorTintColor:", "v@:@"),
            ("currentPageIndicatorTintColor", "@@:"),
            ("setDefersCurrentPageDisplay:", "v@:B"),
            ("defersCurrentPageDisplay", "B@:"),
            ("updateCurrentPageDisplay", "v@:"),
            ("sizeForNumberOfPages:", "{CGSize}@:q"),
            ("setIndicatorImage:forPage:", "v@:@q"),
            ("indicatorImageForPage:", "@@:q"),
            ("setPreferredIndicatorImage:", "v@:@"),
            ("preferredIndicatorImage", "@@:"),
            ("setBackgroundStyle:", "v@:q"),
            ("backgroundStyle", "q@:"),
            ("setAllowsContinuousInteraction:", "v@:B"),
            ("allowsContinuousInteraction", "B@:"),
            ("setDirection:", "v@:q"),
            ("direction", "q@:"),
        ],
        "UIActivityIndicatorView" => vec![
            ("initWithActivityIndicatorStyle:", "@@:q"),
            ("initWithFrame:", "@@:{CGRect}"),
            ("startAnimating", "v@:"),
            ("stopAnimating", "v@:"),
            ("isAnimating", "B@:"),
            ("setActivityIndicatorViewStyle:", "v@:q"),
            ("activityIndicatorViewStyle", "q@:"),
            ("setHidesWhenStopped:", "v@:B"),
            ("hidesWhenStopped", "B@:"),
            ("setColor:", "v@:@"),
            ("color", "@@:"),
        ],
        "UIProgressView" => vec![
            ("initWithProgressViewStyle:", "@@:q"),
            ("setProgress:", "v@:f"),
            ("progress", "f@:"),
            ("setProgress:animated:", "v@:fB"),
            ("setProgressViewStyle:", "v@:q"),
            ("progressViewStyle", "q@:"),
            ("setProgressTintColor:", "v@:@"),
            ("progressTintColor", "@@:"),
            ("setTrackTintColor:", "v@:@"),
            ("trackTintColor", "@@:"),
            ("setProgressImage:", "v@:@"),
            ("progressImage", "@@:"),
            ("setTrackImage:", "v@:@"),
            ("trackImage", "@@:"),
            ("setObservedProgress:", "v@:@"),
            ("observedProgress", "@@:"),
            ("trackRectForBounds:", "{CGRect}@:{CGRect}"),
            ("progressRectForBounds:", "{CGRect}@:{CGRect}"),
        ],
        "UIRefreshControl" => vec![
            ("initWithFrame:", "@@:{CGRect}"),
            ("beginRefreshing", "v@:"),
            ("endRefreshing", "v@:"),
            ("isRefreshing", "B@:"),
            ("setAttributedTitle:", "v@:@"),
            ("attributedTitle", "@@:"),
            ("setTintColor:", "v@:@"),
            ("tintColor", "@@:"),
        ],
        "UIPickerView" => vec![
            ("setDataSource:", "v@:@"),
            ("dataSource", "@@:"),
            ("setDelegate:", "v@:@"),
            ("delegate", "@@:"),
            ("setShowsSelectionIndicator:", "v@:B"),
            ("showsSelectionIndicator", "B@:"),
            ("numberOfComponents", "q@:"),
            ("numberOfRowsInComponent:", "q@:q"),
            ("rowSizeForComponent:", "{CGSize}@:q"),
            ("viewForRow:forComponent:", "@@:qq"),
            ("reloadAllComponents", "v@:"),
            ("reloadComponent:", "v@:q"),
            ("selectRow:inComponent:animated:", "v@:qqB"),
            ("selectedRowInComponent:", "q@:q"),
        ],
        "UIDatePicker" => vec![
            ("setDate:", "v@:@"),
            ("date", "@@:"),
            ("setDate:animated:", "v@:@B"),
            ("setDatePickerMode:", "v@:q"),
            ("datePickerMode", "q@:"),
            ("setMinimumDate:", "v@:@"),
            ("minimumDate", "@@:"),
            ("setMaximumDate:", "v@:@"),
            ("maximumDate", "@@:"),
            ("setCountDownDuration:", "v@:d"),
            ("countDownDuration", "d@:"),
            ("setMinuteInterval:", "v@:q"),
            ("minuteInterval", "q@:"),
            ("setCalendar:", "v@:@"),
            ("calendar", "@@:"),
            ("setLocale:", "v@:@"),
            ("locale", "@@:"),
            ("setTimeZone:", "v@:@"),
            ("timeZone", "@@:"),
            ("setPreferredDatePickerStyle:", "v@:q"),
            ("preferredDatePickerStyle", "q@:"),
            ("setCompactStyle:", "v@:q"),
            ("compactStyle", "q@:"),
        ],
        "UIStackView" => vec![
            ("initWithArrangedSubviews:", "@@:@"),
            ("addArrangedSubview:", "v@:@"),
            ("removeArrangedSubview:", "v@:@"),
            ("insertArrangedSubview:atIndex:", "v@:@q"),
            ("arrangedSubviews", "@@:"),
            ("setAxis:", "v@:q"),
            ("axis", "q@:"),
            ("setDistribution:", "v@:q"),
            ("distribution", "q@:"),
            ("setAlignment:", "v@:q"),
            ("alignment", "q@:"),
            ("setSpacing:", "v@:d"),
            ("spacing", "d@:"),
            ("setCustomSpacing:afterView:", "v@:d@"),
            ("customSpacingAfterView:", "d@:@"),
            ("setBaselineRelativeArrangement:", "v@:B"),
            ("isBaselineRelativeArrangement", "B@:"),
            ("setLayoutMarginsRelativeArrangement:", "v@:B"),
            ("isLayoutMarginsRelativeArrangement", "B@:"),
        ],
        _ => vec![],
    }
}

pub fn setup_view_state(rt: &mut UIKitRuntime, id: ViewId, class: &str) {
    if rt.class_inherits(class, "UIControl") {
        rt.wave2.control_ext.entry(id).or_insert_with(ControlExt::default);
    }
    if rt.class_inherits(class, "UIButton") {
        rt.buttons.entry(id).or_insert(UIButton {
            view: id,
            title: String::new(),
            title_color: CGColor::blue(),
            tap_count: 0,
            enabled: true,
            targets: Vec::new(),
        });
        if !rt.wave2.button_ext.contains_key(&id) {
            let mut be = ButtonExt::default();
            be.adjusts_highlighted = true;
            be.adjusts_disabled = true;
            let label = new_view(rt, "UILabel");
            rt.setup_view_state(label, "UILabel");
            set_view_background(rt, label, None);
            let _ = rt.insert_subview(id, label, i64::MAX);
            be.title_label = Some(label);
            let iv = new_view(rt, "UIImageView");
            rt.setup_view_state(iv, "UIImageView");
            set_view_background(rt, iv, None);
            let _ = rt.insert_subview(id, iv, i64::MAX);
            be.image_view = Some(iv);
            rt.wave2.button_ext.insert(id, be);
        }
    }
    if rt.class_inherits(class, "UIScrollView") {
        rt.scroll_views.entry(id).or_insert(UIScrollView {
            view: id,
            content_size: CGSize::new(0.0, 0.0),
            content_offset: CGPoint::new(0.0, 0.0),
        });
        rt.wave2.scroll_ext.entry(id).or_insert_with(ScrollExt::default);
    }
    if rt.class_inherits(class, "UITableView") {
        rt.wave2.table_ext.entry(id).or_insert_with(TableExt::default);
        rt.tables.entry(id).or_insert(UITableView {
            view: id,
            sections: Vec::new(),
            selected: None,
            reload_count: 0,
            header_titles: Vec::new(),
            footer_titles: Vec::new(),
            delegate_events: Vec::new(),
            reuse_pool: HashMap::new(),
            next_cell_id: 1,
            editing: false,
            row_height: 44.0,
        });
    }
    if rt.class_inherits(class, "UICollectionView") {
        rt.wave2.collection_ext.entry(id).or_insert_with(CollectionExt::default);
        rt.collections.entry(id).or_insert(UICollectionView {
            view: id,
            sections: Vec::new(),
            item_size: CGSize::new(50.0, 50.0),
            spacing: 10.0,
            line_spacing: 10.0,
            selected: None,
            reload_count: 0,
            reuse_pool: HashMap::new(),
            next_cell_id: 1,
        });
    }
    if rt.class_inherits(class, "UICollectionReusableView")
        || rt.class_inherits(class, "UITableViewCell")
    {
        if !rt.wave2.cell_ext.contains_key(&id) {
            let mut ce = CellExt::default();
            ce.selection_style = 1;
            ce.separator_inset = (0.0, 15.0, 0.0, 0.0);
            ce.should_indent = true;
            ce.indentation_width = 10.0;
            let content = new_view(rt, "UIView");
            rt.setup_view_state(content, "UIView");
            set_view_background(rt, content, None);
            let _ = rt.insert_subview(id, content, i64::MAX);
            ce.content_view = Some(content);
            if rt.class_inherits(class, "UITableViewCell") {
                let label = new_view(rt, "UILabel");
                rt.setup_view_state(label, "UILabel");
                set_view_background(rt, label, None);
                let _ = rt.insert_subview(content, label, i64::MAX);
                ce.text_label = Some(label);
                let detail = new_view(rt, "UILabel");
                rt.setup_view_state(detail, "UILabel");
                set_view_background(rt, detail, None);
                let _ = rt.insert_subview(content, detail, i64::MAX);
                if let Some(l) = rt.labels.get_mut(&detail) {
                    l.font = CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false);
                    l.text_color = CGColor::new(0.55, 0.55, 0.57, 1.0);
                }
                ce.detail_label = Some(detail);
                let iv = new_view(rt, "UIImageView");
                rt.setup_view_state(iv, "UIImageView");
                set_view_background(rt, iv, None);
                let _ = rt.insert_subview(content, iv, i64::MAX);
                ce.image_view = Some(iv);
            }
            rt.wave2.cell_ext.insert(id, ce);
        }
    }
    if rt.class_inherits(class, "UITextField") {
        rt.wave2.text_field_ext.entry(id).or_insert_with(TextFieldExt::default);
        rt.text_fields.entry(id).or_insert(UITextField {
            view: id,
            text: String::new(),
            placeholder: String::new(),
            is_first_responder: false,
            editing: false,
            delegate_events: Vec::new(),
        });
    }
    if rt.class_inherits(class, "UITextView") {
        rt.text_views.entry(id).or_insert(UITextView {
            view: id,
            text: String::new(),
            editable: true,
            selected_range: (0, 0),
            delegate_events: Vec::new(),
        });
        if !rt.wave2.text_view_ext.contains_key(&id) {
            rt.wave2.text_view_ext.insert(id, TextViewExt::default());
            // Backing TextKit objects.
            let storage = rt.alloc_aux("NSTextStorage");
            let lm = rt.alloc_aux("NSLayoutManager");
            let tc = rt.alloc_aux("NSTextContainer");
            let l2 = rt.alloc_aux("NSTextLayoutManager");
            let cs = rt.alloc_aux("NSTextContentStorage");
            rt.setup_aux_state(storage, "NSTextStorage");
            rt.setup_aux_state(lm, "NSLayoutManager");
            rt.setup_aux_state(tc, "NSTextContainer");
            rt.setup_aux_state(l2, "NSTextLayoutManager");
            rt.setup_aux_state(cs, "NSTextContentStorage");
            if let Some(st) = rt.wave2.textkit.storages.get_mut(&storage) {
                st.layout_managers.push(lm);
            }
            if let Some(l) = rt.wave2.textkit.layout_managers.get_mut(&lm) {
                l.storage = storage;
                l.containers.push(tc);
            }
            if let Some(c) = rt.wave2.textkit.containers.get_mut(&tc) {
                c.layout_manager = lm;
                c.text_view = id.0 as u64;
                c.width_tracks_view = true;
                c.height_tracks_view = true;
            }
            if let Some(m) = rt.wave2.textkit.layout_managers2.get_mut(&l2) {
                m.content_storage = cs;
            }
            if let Some(c) = rt.wave2.textkit.content_storages.get_mut(&cs) {
                c.layout_managers.push(l2);
            }
            let e = rt.wave2.text_view_ext.get_mut(&id).unwrap();
            e.text_storage = storage;
            e.layout_manager = lm;
            e.text_container = tc;
            e.text_layout_manager = l2;
            e.text_content_storage = cs;
        }
    }
    if rt.class_inherits(class, "UISearchBar") {
        rt.search_bars.entry(id).or_insert(UISearchBar {
            view: id,
            text: String::new(),
            placeholder: String::new(),
            scope_titles: Vec::new(),
            selected_scope: 0,
            delegate_events: Vec::new(),
        });
        if !rt.wave2.search_bar_ext.contains_key(&id) {
            let field = new_view(rt, "UITextField");
            rt.setup_view_state(field, "UITextField");
            let cancel = new_view(rt, "UIButton");
            rt.setup_view_state(cancel, "UIButton");
            let seg = new_view(rt, "UISegmentedControl");
            rt.setup_view_state(seg, "UISegmentedControl");
            let mut sb = SearchBarExt::default();
            sb.text_field = field;
            sb.cancel_button = cancel;
            sb.segmented = seg;
            sb.translucent = true;
            rt.wave2.search_bar_ext.insert(id, sb);
        }
    }
    if rt.class_inherits(class, "UIActivityIndicatorView") {
        rt.wave2.indicator_ext.entry(id).or_insert(IndicatorExt {
            style: 2,
            animating: false,
            hides_when_stopped: true,
            color: None,
        });
        rt.activity_indicators.entry(id).or_insert(UIActivityIndicatorView {
            view: id,
            animating: false,
            style: ActivityIndicatorStyle::Medium,
            hides_when_stopped: true,
        });
    }
    if rt.class_inherits(class, "UIProgressView") {
        rt.wave2.progress_ext.entry(id).or_insert_with(ProgressExt::default);
        rt.progress_views.entry(id).or_insert(UIProgressView {
            view: id,
            progress: 0.0,
            animated_sets: 0,
        });
    }
    if rt.class_inherits(class, "UIPageControl") {
        rt.wave2.page_ext.entry(id).or_insert_with(PageExt::default);
        rt.page_controls.entry(id).or_insert(UIPageControl {
            view: id,
            number_of_pages: 0,
            current_page: 0,
            hides_for_single_page: false,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UISegmentedControl") {
        rt.wave2.segmented_ext.entry(id).or_insert(SegmentedExt {
            selected: -1,
            ..SegmentedExt::default()
        });
        rt.segmented_controls.entry(id).or_insert(UISegmentedControl {
            view: id,
            segments: Vec::new(),
            selected_segment_index: -1,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UISlider") {
        rt.wave2.slider_ext.entry(id).or_insert(SliderExt {
            value: 0.0,
            min: 0.0,
            max: 1.0,
            continuous: true,
            ..SliderExt::default()
        });
        rt.sliders.entry(id).or_insert(UISlider {
            view: id,
            value: 0.0,
            minimum_value: 0.0,
            maximum_value: 1.0,
            continuous: true,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UISwitch") {
        rt.wave2.switch_ext.entry(id).or_insert_with(SwitchExt::default);
        rt.switches.entry(id).or_insert(UISwitch {
            view: id,
            on: false,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UIStepper") {
        rt.wave2.stepper_ext.entry(id).or_insert(StepperExt {
            value: 0.0,
            min: 0.0,
            max: 100.0,
            step: 1.0,
            autorepeat: true,
            continuous: true,
            ..StepperExt::default()
        });
        rt.steppers.entry(id).or_insert(UIStepper {
            view: id,
            value: 0.0,
            minimum_value: 0.0,
            maximum_value: 100.0,
            step_value: 1.0,
            wraps: false,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UIPickerView") {
        rt.wave2.picker_ext.entry(id).or_insert_with(PickerExt::default);
        rt.pickers.entry(id).or_insert(UIPickerView {
            view: id,
            components: Vec::new(),
            selected_rows: Vec::new(),
            delegate_events: Vec::new(),
        });
    }
    if rt.class_inherits(class, "UIDatePicker") {
        rt.wave2.date_ext.entry(id).or_insert_with(DateExt::default);
        rt.date_pickers.entry(id).or_insert(UIDatePicker {
            view: id,
            date: 946_684_800,
            mode: UIDatePickerMode::Date,
            minimum_date: None,
            maximum_date: None,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UIRefreshControl") {
        rt.wave2.refresh_ext.entry(id).or_insert_with(RefreshExt::default);
        rt.refresh_controls.entry(RefreshControlId(id.0)).or_insert(UIRefreshControl {
            id: RefreshControlId(id.0),
            refreshing: false,
            value_changed_count: 0,
        });
    }
    if rt.class_inherits(class, "UIStackView") {
        rt.stacks.entry(id).or_insert(UIStackView {
            view: id,
            axis: StackAxis::Horizontal,
            spacing: 0.0,
            arranged_subviews: Vec::new(),
        });
        rt.wave2.stack_ext.entry(id).or_insert_with(StackExt::default);
    }
    sync_ext_from_lib(rt, id);
}

pub fn setup_aux_state(rt: &mut UIKitRuntime, id: u64, class: &str) {
    if rt.class_inherits(class, "UICollectionViewLayout") {
        let kind = if rt.class_inherits(class, "UICollectionViewCompositionalLayout") {
            LayoutKind::Compositional
        } else if rt.class_inherits(class, "UICollectionViewFlowLayout") {
            LayoutKind::Flow
        } else {
            LayoutKind::Custom
        };
        rt.wave2.layouts.entry(id).or_insert(LayoutState {
            kind,
            ..LayoutState::default()
        });
    }
    if rt.class_inherits(class, "UICollectionViewLayoutAttributes") {
        rt.wave2.layout_attrs.entry(id).or_insert_with(LayoutAttrState::default);
    }
    if rt.class_inherits(class, "UICollectionViewLayoutInvalidationContext") {
        rt.wave2.invalidation_contexts.entry(id).or_insert_with(InvalidationState::default);
    }
    if rt.class_inherits(class, "UIButtonConfiguration") {
        rt.wave2.button_configs.entry(id).or_insert_with(ButtonConfigState::default);
    }
    if rt.class_inherits(class, "UIListContentConfiguration") {
        rt.wave2.list_contents.entry(id).or_insert_with(ListContentState::default);
    }
    if rt.class_inherits(class, "UICellConfigurationState") {
        rt.wave2.cell_states.entry(id).or_insert_with(CellConfigState::default);
    }
}

pub fn button_title_for_state(be: &ButtonExt, state: u64) -> Option<String> {
    if let Some(t) = be.titles.get(&state) {
        return Some(t.clone());
    }
    if let Some(runs) = be.attributed_titles.get(&state) {
        return Some(runs.iter().map(|r| r.text.as_str()).collect());
    }
    if state != 0 {
        if let Some(t) = be.titles.get(&0) {
            return Some(t.clone());
        }
        if let Some(runs) = be.attributed_titles.get(&0) {
            return Some(runs.iter().map(|r| r.text.as_str()).collect());
        }
    }
    None
}

pub fn button_image_for_state(be: &ButtonExt, state: u64) -> Option<u64> {
    be.images.get(&state).copied().or_else(|| be.images.get(&0).copied())
}

pub fn button_bg_for_state(be: &ButtonExt, state: u64) -> Option<u64> {
    be.background_images.get(&state).copied().or_else(|| be.background_images.get(&0).copied())
}

pub fn button_title_color(rt: &UIKitRuntime, id: ViewId, be: &ButtonExt, state: u64) -> CGColor {
    if let Some(c) = be.title_colors.get(&state) {
        return *c;
    }
    if let Some(c) = be.title_colors.get(&0) {
        return *c;
    }
    if state == 2 {
        return CGColor::new(0.55, 0.55, 0.57, 1.0);
    }
    rt.effective_tint(id)
}

pub fn button_intrinsic_size(rt: &UIKitRuntime, id: ViewId) -> CGSize {
    let Some(be) = rt.wave2.button_ext.get(&id) else {
        // Buttons created through the base runtime API carry
        // their title in the buttons map, not in button_ext.
        // Measure that title at the default button font so
        // stack layout never sees a zero intrinsic size for a
        // real button.
        let Some(button) = rt.buttons.get(&id) else {
            return CGSize::new(-1.0, -1.0);
        };
        let font = CGFont::test_font(17.0);
        let w = font.measure_text(&button.title) + 24.0;
        let h = (font.line_height() + 12.0).max(30.0);
        return CGSize::new(w.ceil(), h.ceil());
    };
    let (title_w, title_h) = match be.title_label.and_then(|l| rt.labels.get(&l)) {
        Some(label) => (label.font.measure_text(&be.title), label.font.line_height()),
        None => (0.0, 0.0),
    };
    let (img_w, img_h) = match be.image {
        Some(h) => {
            let sz = image_point_size(rt, h);
            (sz.width, sz.height)
        }
        None => (0.0, 0.0),
    };
    let spacing = be.config_image_padding;
    let (mut w, mut h) = if title_w > 0.0 && img_w > 0.0 {
        (
            title_w + spacing + img_w,
            title_h.max(img_h),
        )
    } else {
        (title_w.max(img_w), title_h.max(img_h))
    };
    w += be.content_insets.1 + be.content_insets.3 + 24.0;
    h += be.content_insets.0 + be.content_insets.2 + 12.0;
    if be.title.is_empty() && img_w == 0.0 {
        h = h.max(44.0);
    }
    CGSize::new(w.ceil(), h.ceil().max(30.0))
}

fn state_of(rt: &UIKitRuntime, id: ViewId) -> u64 {
    let mut s = 0u64;
    if let Some(ce) = rt.wave2.control_ext.get(&id) {
        if ce.highlighted {
            s |= 1;
        }
        if !ce.enabled {
            s |= 2;
        }
        if ce.selected {
            s |= 4;
        }
    }
    s
}

fn touch_inside_view(rt: &UIKitRuntime, id: ViewId, touch: u64) -> bool {
    let Some(t) = rt.wave2.touches.get(&touch) else {
        return false;
    };
    let window_point = CGPoint::new(t.location.0, t.location.1);
    let local = rt.point_from_window(id, window_point);
    view_bounds(rt, id).contains(local)
}

fn control_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "isEnabled" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| i64::from(c.enabled)).unwrap_or(1),
        ),
        "setEnabled:" => {
            let enabled = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.enabled = enabled;
            }
            if let Some(btn) = rt.buttons.get_mut(&id) {
                btn.enabled = enabled;
            }
            if rt.class_inherits(&view_class(rt, id), "UIButton") {
                sync_button_state(rt, id);
            }
            DispatchValue::Void
        }
        "isSelected" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| i64::from(c.selected)).unwrap_or(0),
        ),
        "setSelected:" => {
            let b = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.selected = b;
            }
            if rt.class_inherits(&view_class(rt, id), "UIButton") {
                sync_button_state(rt, id);
            }
            DispatchValue::Void
        }
        "isHighlighted" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| i64::from(c.highlighted)).unwrap_or(0),
        ),
        "setHighlighted:" => {
            let b = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.highlighted = b;
            }
            if rt.class_inherits(&view_class(rt, id), "UIButton") {
                sync_button_state(rt, id);
            }
            DispatchValue::Void
        }
        "state" => dv_int(state_of(rt, id) as i64),
        "contentHorizontalAlignment" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| c.content_horizontal).unwrap_or(0),
        ),
        "setContentHorizontalAlignment:" => {
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.content_horizontal = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "contentVerticalAlignment" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| c.content_vertical).unwrap_or(0),
        ),
        "setContentVerticalAlignment:" => {
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.content_vertical = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "addTarget:action:forControlEvents:" => {
            let target = carg::object(args, 0);
            let action = carg::text(args, 1);
            let events = carg::int(args, 2) as u64;
            if let Some(b) = rt.buttons.get_mut(&id) {
                b.targets.push(ButtonTarget { target, action: action.clone(), events });
            }
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.targets.push(ButtonTarget { target, action, events });
            }
            DispatchValue::Void
        }
        "removeTarget:action:forControlEvents:" => {
            let target = carg::object(args, 0);
            let action = carg::text(args, 1);
            let events = carg::int(args, 2) as u64;
            let keep = |t: &ButtonTarget| {
                let target_ok = target == 0 || t.target == target;
                let action_ok = action.is_empty() || t.action == action;
                !(target_ok && action_ok && t.events & events != 0)
            };
            if let Some(b) = rt.buttons.get_mut(&id) {
                b.targets.retain(keep);
            }
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.targets.retain(keep);
            }
            DispatchValue::Void
        }
        "allTargets" => {
            let mut out: Vec<u64> = Vec::new();
            if let Some(ce) = rt.wave2.control_ext.get(&id) {
                for t in &ce.targets {
                    if t.target != 0 && !out.contains(&t.target) {
                        out.push(t.target);
                    }
                }
            }
            DispatchValue::Objects(out)
        }
        "allControlEvents" => {
            let mut all = 0u64;
            if let Some(ce) = rt.wave2.control_ext.get(&id) {
                for t in &ce.targets {
                    all |= t.events;
                }
            }
            dv_int(all as i64)
        }
        "actionsForTarget:forControlEvent:" => {
            let target = carg::object(args, 0);
            let event = carg::int(args, 1) as u64;
            let mut out: Vec<String> = Vec::new();
            if let Some(ce) = rt.wave2.control_ext.get(&id) {
                for t in &ce.targets {
                    if (target == 0 || t.target == target) && t.events & event != 0 {
                        out.push(t.action.clone());
                    }
                }
            }
            if out.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Texts(out)
            }
        }
        "sendAction:to:forEvent:" => {
            let action = carg::text(args, 0);
            let target = carg::object(args, 1);
            if action.is_empty() {
                dv_int(0)
            } else {
                rt.wave2.pending_events.push(Wave2Event::Action {
                    sender: id,
                    target,
                    action,
                });
                dv_int(1)
            }
        }
        "sendActionsForControlEvents:" => {
            let events = carg::int(args, 0) as u64;
            rt.fire_control_events(id, events);
            DispatchValue::Void
        }
        "addAction:forControlEvents:" => {
            let a = carg::object(args, 0);
            let events = carg::int(args, 1) as u64;
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.actions.push((a, events));
            }
            DispatchValue::Void
        }
        "removeAction:forControlEvents:" => {
            let a = carg::object(args, 0);
            let events = carg::int(args, 1) as u64;
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.actions.retain(|(x, e)| !(*x == a && e & events != 0));
            }
            DispatchValue::Void
        }
        "removeActionWithIdentifier:forControlEvents:" => {
            let ident = carg::text(args, 0);
            let events = carg::int(args, 1) as u64;
            let mut drop_ids: Vec<u64> = Vec::new();
            if let Some(ce) = rt.wave2.control_ext.get(&id) {
                for (a, _) in &ce.actions {
                    if rt.wave2.menu_elements.get(a).map(|x| x.identifier == ident).unwrap_or(false) {
                        drop_ids.push(*a);
                    }
                }
            }
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.actions.retain(|(x, e)| !(drop_ids.contains(x) && e & events != 0));
            }
            DispatchValue::Void
        }
        "enumerateEventHandlers:" => DispatchValue::Void,
        "isTracking" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| i64::from(c.tracking)).unwrap_or(0),
        ),
        "isTouchInside" => dv_int(
            rt.wave2.control_ext.get(&id).map(|c| i64::from(c.touch_inside)).unwrap_or(0),
        ),
        "beginTrackingWithTouch:withEvent:" => {
            let p = carg::object(args, 0);
            let inside = touch_inside_view(rt, id, p);
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.tracking = true;
                ce.touch_inside = inside;
            }
            dv_int(1)
        }
        "continueTrackingWithTouch:withEvent:" => {
            let p = carg::object(args, 0);
            let inside = touch_inside_view(rt, id, p);
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.touch_inside = inside;
            }
            dv_int(1)
        }
        "endTrackingWithTouch:withEvent:" => {
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.tracking = false;
            }
            DispatchValue::Void
        }
        "cancelTrackingWithEvent:" => {
            if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                ce.tracking = false;
                ce.touch_inside = false;
            }
            DispatchValue::Void
        }
        "addInteraction:" => DispatchValue::Void,
        "pointerStyleForInteraction:" => DispatchValue::Object(0),
        "menuAttachmentPointForInteraction:" => DispatchValue::Point(coregraphics::CGPoint::new(0.0, 0.0)),
        "menuForInteraction:" => DispatchValue::Object(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn sync_button_state(rt: &mut UIKitRuntime, id: ViewId) {
    let st = state_of(rt, id);
    let be = match rt.wave2.button_ext.get(&id) {
        Some(b) => b.clone(),
        None => return,
    };
    let title = button_title_for_state(&be, st).unwrap_or_default();
    let image = button_image_for_state(&be, st);
    let bg = button_bg_for_state(&be, st);
    if let Some(b) = rt.wave2.button_ext.get_mut(&id) {
        b.title = title.clone();
        b.image = image;
        b.background_image = bg;
    }
    let resolved_title_color = button_title_color(rt, id, &be, st);
    if let Some(l) = be.title_label {
        if let Some(label) = rt.labels.get_mut(&l) {
            label.text = title.clone();
            label.text_color = resolved_title_color;
        }
        if let Some(le) = rt.wave2.label_ext.get_mut(&l) {
            le.shadow_color = be.title_shadow_colors.get(&st).copied().or_else(|| be.title_shadow_colors.get(&0).copied());
        }
    }
    if let Some(iv) = be.image_view {
        if let Some(ie) = rt.wave2.image_view_ext.get_mut(&iv) {
            ie.image = image.unwrap_or(0);
        }
    }
    if let Some(btn) = rt.buttons.get_mut(&id) {
        btn.title = title;
        btn.title_color = resolved_title_color;
        btn.enabled = rt.wave2.control_ext.get(&id).map(|c| c.enabled).unwrap_or(true);
    }
}

fn button_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let st = state_of(rt, id);
    let v = match selector {
        "initWithFrame:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            DispatchValue::Object(id.0 as u64)
        }
        "buttonType" => dv_int(rt.wave2.button_ext.get(&id).map(|b| b.button_type).unwrap_or(0)),
        "setTitle:forState:" => {
            let t = carg::text(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.titles.insert(s, t);
            }
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "titleForState:" => {
            let s = carg::int(args, 0) as u64;
            match rt.wave2.button_ext.get(&id).and_then(|b| button_title_for_state(b, s)) {
                Some(t) => DispatchValue::Text(t),
                None => DispatchValue::Object(0),
            }
        }
        "currentTitle" => DispatchValue::Text(
            rt.wave2.button_ext.get(&id).map(|b| b.title.clone()).unwrap_or_default(),
        ),
        "setTitleColor:forState:" => {
            let c = carg::object(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(color) = rt.color(c) {
                if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                    be.title_colors.insert(s, color);
                }
            }
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "titleColorForState:" => {
            let s = carg::int(args, 0) as u64;
            match rt.wave2.button_ext.get(&id).and_then(|b| b.title_colors.get(&s).copied()) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "currentTitleColor" => {
            let c = rt.wave2.button_ext.get(&id).map(|b| button_title_color(rt, id, b, st)).unwrap_or(CGColor::black());
            DispatchValue::Object(rt.register_color(c))
        }
        "setTitleShadowColor:forState:" => {
            let c = carg::object(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(color) = rt.color(c) {
                if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                    be.title_shadow_colors.insert(s, color);
                }
            }
            DispatchValue::Void
        }
        "titleShadowColorForState:" => {
            let s = carg::int(args, 0) as u64;
            match rt.wave2.button_ext.get(&id).and_then(|b| b.title_shadow_colors.get(&s).copied()) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "currentTitleShadowColor" => {
            match rt.wave2.button_ext.get(&id).and_then(|b| b.title_shadow_colors.get(&st).copied().or_else(|| b.title_shadow_colors.get(&0).copied())) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setImage:forState:" => {
            let img = carg::object(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                if img == 0 {
                    be.images.remove(&s);
                } else {
                    be.images.insert(s, img);
                }
            }
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "imageForState:" => {
            let s = carg::int(args, 0) as u64;
            DispatchValue::Object(rt.wave2.button_ext.get(&id).and_then(|b| button_image_for_state(b, s)).unwrap_or(0))
        }
        "currentImage" => DispatchValue::Object(
            rt.wave2.button_ext.get(&id).and_then(|b| b.image).unwrap_or(0),
        ),
        "setBackgroundImage:forState:" => {
            let img = carg::object(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                if img == 0 {
                    be.background_images.remove(&s);
                } else {
                    be.background_images.insert(s, img);
                }
            }
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "backgroundImageForState:" => {
            let s = carg::int(args, 0) as u64;
            DispatchValue::Object(rt.wave2.button_ext.get(&id).and_then(|b| button_bg_for_state(b, s)).unwrap_or(0))
        }
        "currentBackgroundImage" => DispatchValue::Object(
            rt.wave2.button_ext.get(&id).and_then(|b| b.background_image).unwrap_or(0),
        ),
        "setAttributedTitle:forState:" => {
            let runs = carg::attributed(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.attributed_titles.insert(s, runs.clone());
                let text: String = runs.iter().map(|r| r.text.as_str()).collect();
                be.titles.insert(s, text);
            }
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "attributedTitleForState:" => {
            let s = carg::int(args, 0) as u64;
            match rt.wave2.button_ext.get(&id).and_then(|b| b.attributed_titles.get(&s).cloned()) {
                Some(r) => DispatchValue::Attributed(r),
                None => DispatchValue::Object(0),
            }
        }
        "currentAttributedTitle" => {
            match rt.wave2.button_ext.get(&id).and_then(|b| b.attributed_titles.get(&st).cloned().or_else(|| b.attributed_titles.get(&0).cloned())) {
                Some(r) => DispatchValue::Attributed(r),
                None => DispatchValue::Object(0),
            }
        }
        "titleLabel" => DispatchValue::Object(
            rt.wave2.button_ext.get(&id).and_then(|b| b.title_label).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "imageView" => DispatchValue::Object(
            rt.wave2.button_ext.get(&id).and_then(|b| b.image_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setContentEdgeInsets:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.content_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "contentEdgeInsets" => dv_insets(
            rt.wave2.button_ext.get(&id).map(|b| b.content_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setTitleEdgeInsets:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.title_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "titleEdgeInsets" => dv_insets(
            rt.wave2.button_ext.get(&id).map(|b| b.title_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setImageEdgeInsets:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.image_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "imageEdgeInsets" => dv_insets(
            rt.wave2.button_ext.get(&id).map(|b| b.image_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setAdjustsImageWhenHighlighted:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.adjusts_highlighted = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "adjustsImageWhenHighlighted" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.adjusts_highlighted)).unwrap_or(0),
        ),
        "setAdjustsImageWhenDisabled:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.adjusts_disabled = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "adjustsImageWhenDisabled" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.adjusts_disabled)).unwrap_or(0),
        ),
        "setShowsTouchWhenHighlighted:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.shows_touch = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsTouchWhenHighlighted" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.shows_touch)).unwrap_or(0),
        ),
        "setReversesTitleShadowWhenHighlighted:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.reverses_shadow = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "reversesTitleShadowWhenHighlighted" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.reverses_shadow)).unwrap_or(0),
        ),
        "setConfiguration:" => {
            let cfg = carg::object(args, 0);
            if cfg != 0 {
                apply_button_configuration(rt, id, cfg);
            }
            DispatchValue::Void
        }
        "configuration" => {
            let cfg = rt.alloc_aux("UIButtonConfiguration");
            let be = rt.wave2.button_ext.get(&id).cloned().unwrap_or_default();
            let mut bcs = ButtonConfigState {
                title: if be.title.is_empty() { None } else { Some(be.title.clone()) },
                image: be.image,
                ..ButtonConfigState::default()
            };
            bcs.base_background_color = be.config_base_bg;
            bcs.base_foreground_color = be.config_base_fg;
            bcs.corner_style = be.config_corner_style;
            bcs.image_padding = be.config_image_padding;
            bcs.content_insets = be.content_insets;
            rt.wave2.button_configs.insert(cfg, bcs);
            DispatchValue::Object(cfg)
        }
        "setMenu:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.menu = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "menu" => DispatchValue::Object(rt.wave2.button_ext.get(&id).map(|b| b.menu).unwrap_or(0)),
        "setShowsMenuAsPrimaryAction:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.shows_menu_primary = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsMenuAsPrimaryAction" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.shows_menu_primary)).unwrap_or(0),
        ),
        "setChangesSelectionAsPrimaryAction:" => {
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.changes_selection = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "changesSelectionAsPrimaryAction" => dv_int(
            rt.wave2.button_ext.get(&id).map(|b| i64::from(b.changes_selection)).unwrap_or(0),
        ),
        "contentRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            let be = rt.wave2.button_ext.get(&id).cloned().unwrap_or_default();
            dv_rect(RectF {
                x: b.x + be.content_insets.1,
                y: b.y + be.content_insets.0,
                w: (b.w - be.content_insets.1 - be.content_insets.3).max(0.0),
                h: (b.h - be.content_insets.0 - be.content_insets.2).max(0.0),
            })
        }
        "titleRectForContentRect:" => {
            let c = rectf_of(carg::rect(args, 0));
            let be = rt.wave2.button_ext.get(&id).cloned().unwrap_or_default();
            let (_, title_rect, _) = button_layout(rt, id, c);
            let _ = be;
            dv_rect(title_rect)
        }
        "imageRectForContentRect:" => {
            let c = rectf_of(carg::rect(args, 0));
            let (_, _, image_rect) = button_layout(rt, id, c);
            dv_rect(image_rect)
        }
        "setBackgroundColor:" => {
            let c = carg::object(args, 0);
            set_view_background(rt, id, rt.color(c));
            DispatchValue::Void
        }
        "updateConfiguration" => {
            sync_button_state(rt, id);
            DispatchValue::Void
        }
        "setPreferredSymbolConfiguration:forImageInState:" => DispatchValue::Void,
        "preferredSymbolConfigurationForImageInState:" => DispatchValue::Object(0),
        "setPrimaryAction:" => {
            let a = carg::object(args, 0);
            if a != 0 {
                if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                    ce.actions.push((a, 1 << 6));
                }
            }
            DispatchValue::Void
        }
        "primaryAction" => DispatchValue::Object(
            rt.wave2.control_ext.get(&id).and_then(|c| c.actions.iter().find(|(_, e)| e & (1 << 6) != 0).map(|(a, _)| *a)).unwrap_or(0),
        ),
        "setIsPointerInteractionEnabled:" => DispatchValue::Void,
        "isPointerInteractionEnabled" => dv_int(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn button_layout(
    rt: &UIKitRuntime,
    id: ViewId,
    bounds: RectF,
) -> (RectF, RectF, RectF) {
    let be = match rt.wave2.button_ext.get(&id) {
        Some(b) => b.clone(),
        None => return (bounds, bounds, bounds),
    };
    let content = RectF {
        x: bounds.x + be.content_insets.1,
        y: bounds.y + be.content_insets.0,
        w: (bounds.w - be.content_insets.1 - be.content_insets.3).max(0.0),
        h: (bounds.h - be.content_insets.0 - be.content_insets.2).max(0.0),
    };
    let (title_w, title_h) = match be.title_label.and_then(|l| rt.labels.get(&l)) {
        Some(label) => (label.font.measure_text(&be.title), label.font.line_height()),
        None => (0.0, 0.0),
    };
    let (img_w, img_h) = match be.image {
        Some(h) => {
            let sz = image_point_size(rt, h);
            (sz.width, sz.height)
        }
        None => (0.0, 0.0),
    };
    let spacing = be.config_image_padding;
    let total_w = if title_w > 0.0 && img_w > 0.0 {
        title_w + spacing + img_w
    } else {
        title_w.max(img_w)
    };
    let mut x = content.x + (content.w - total_w) / 2.0;
    let image_rect = if img_w > 0.0 {
        let r = RectF {
            x: x + be.image_insets.1,
            y: content.y + (content.h - img_h) / 2.0 + be.image_insets.0,
            w: img_w,
            h: img_h,
        };
        x += img_w + spacing;
        r
    } else {
        RectF { x: content.x, y: content.y, w: 0.0, h: 0.0 }
    };
    let title_rect = RectF {
        x: x + be.title_insets.1,
        y: content.y + (content.h - title_h) / 2.0 + be.title_insets.0,
        w: title_w.min(content.w),
        h: title_h,
    };
    (content, title_rect, image_rect)
}

fn apply_button_configuration(rt: &mut UIKitRuntime, id: ViewId, cfg: u64) {
    let Some(bcs) = rt.wave2.button_configs.get(&cfg).cloned() else {
        return;
    };
    if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
        if let Some(t) = &bcs.title {
            be.titles.insert(0, t.clone());
        }
        if let Some(runs) = &bcs.attributed_title {
            be.attributed_titles.insert(0, runs.clone());
        }
        if let Some(img) = bcs.image {
            be.images.insert(0, img);
        }
        be.config_base_bg = bcs.base_background_color;
        be.config_base_fg = bcs.base_foreground_color;
        be.config_corner_style = bcs.corner_style;
        be.config_image_padding = bcs.image_padding;
        be.content_insets = bcs.content_insets;
    }
    if let Some(bg) = bcs.base_background_color {
        set_view_background(rt, id, Some(bg));
    }
    if let Some(fg) = bcs.base_foreground_color {
        if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
            be.title_colors.insert(0, fg);
        }
    }
    let radius = match bcs.corner_style {
        1 => 8.0,
        2 => 12.0,
        3 => view_frame(rt, id).size.height / 2.0,
        _ => 0.0,
    };
    if radius > 0.0 {
        if let Some(v) = rt.views.get_mut(&id) {
            v.layer.corner_radius = radius;
        }
    }
    sync_button_state(rt, id);
}

pub fn update_scroll_content_size(
    rt: &mut UIKitRuntime,
    id: ViewId,
    frames: &HashMap<ViewId, CGRect>,
) {
    let explicit = rt.wave2.scroll_ext.get(&id).map(|s| s.explicit_content_size).unwrap_or(false);
    if explicit {
        return;
    }
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;
    for child in view_subviews(rt, id) {
        if let Some(f) = frames.get(&child) {
            max_x = max_x.max(f.origin.x + f.size.width);
            max_y = max_y.max(f.origin.y + f.size.height);
        }
    }
    set_scroll_content_size(rt, id, CGSize::new(max_x, max_y));
}

fn scroll_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "setContentOffset:" | "setContentOffset:animated:" => {
            let p = carg::point(args, 0);
            set_scroll_offset(rt, id, p);
            rt.wave2.pending_events.push(Wave2Event::ScrollDidScroll { view: id });
            DispatchValue::Void
        }
        "contentOffset" => DispatchValue::Point(scroll_offset(rt, id)),
        "setContentSize:" => {
            let s = carg::size(args, 0);
            set_scroll_content_size(rt, id, s);
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.explicit_content_size = true;
            }
            DispatchValue::Void
        }
        "contentSize" => DispatchValue::Size(scroll_content_size(rt, id)),
        "setContentInset:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.content_inset = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "contentInset" => dv_insets(
            rt.wave2.scroll_ext.get(&id).map(|s| s.content_inset).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "adjustedContentInset" => {
            let base = rt.wave2.scroll_ext.get(&id).map(|s| s.content_inset).unwrap_or((0.0, 0.0, 0.0, 0.0));
            let behavior = rt.wave2.scroll_ext.get(&id).map(|s| s.behavior).unwrap_or(0);
            if behavior == 2 {
                dv_insets(base)
            } else {
                let safe = rt.safe_area_insets(id);
                dv_insets((
                    base.0 + safe.0,
                    base.1 + safe.1,
                    base.2 + safe.2,
                    base.3 + safe.3,
                ))
            }
        }
        "setDirectionalContentInsets:" => {
            let rtl = rt.effective_traits(id).layout_direction == 1;
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                let d = carg::insets(args, 0);
                se.content_inset = (d.0, if rtl { d.3 } else { d.1 }, d.2, if rtl { d.1 } else { d.3 });
            }
            DispatchValue::Void
        }
        "directionalContentInsets" => {
            let i = rt.wave2.scroll_ext.get(&id).map(|s| s.content_inset).unwrap_or((0.0, 0.0, 0.0, 0.0));
            let rtl = rt.effective_traits(id).layout_direction == 1;
            dv_insets((i.0, if rtl { i.3 } else { i.1 }, i.2, if rtl { i.1 } else { i.3 }))
        }
        "setScrollIndicatorInsets:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.vertical_indicator_insets = carg::insets(args, 0);
                se.horizontal_indicator_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "scrollIndicatorInsets" => dv_insets(
            rt.wave2.scroll_ext.get(&id).map(|s| s.vertical_indicator_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setVerticalScrollIndicatorInsets:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.vertical_indicator_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "verticalScrollIndicatorInsets" => dv_insets(
            rt.wave2.scroll_ext.get(&id).map(|s| s.vertical_indicator_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setHorizontalScrollIndicatorInsets:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.horizontal_indicator_insets = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "horizontalScrollIndicatorInsets" => dv_insets(
            rt.wave2.scroll_ext.get(&id).map(|s| s.horizontal_indicator_insets).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setDelegate:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(
            rt.wave2.scroll_ext.get(&id).map(|s| s.delegate).unwrap_or(0),
        ),
        "setBounces:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.bounces = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "bounces" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.bounces)).unwrap_or(1),
        ),
        "setAlwaysBounceVertical:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.always_bounce_vertical = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "alwaysBounceVertical" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.always_bounce_vertical)).unwrap_or(0),
        ),
        "setAlwaysBounceHorizontal:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.always_bounce_horizontal = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "alwaysBounceHorizontal" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.always_bounce_horizontal)).unwrap_or(0),
        ),
        "setPagingEnabled:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.paging = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isPagingEnabled" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.paging)).unwrap_or(0),
        ),
        "setScrollEnabled:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.scroll_enabled = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isScrollEnabled" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.scroll_enabled)).unwrap_or(1),
        ),
        "setShowsVerticalScrollIndicator:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.shows_vertical = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsVerticalScrollIndicator" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.shows_vertical)).unwrap_or(1),
        ),
        "setShowsHorizontalScrollIndicator:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.shows_horizontal = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsHorizontalScrollIndicator" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.shows_horizontal)).unwrap_or(1),
        ),
        "setIndicatorStyle:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.indicator_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "indicatorStyle" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| s.indicator_style).unwrap_or(0),
        ),
        "setDecelerationRate:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.deceleration = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "decelerationRate" => DispatchValue::Double(
            rt.wave2.scroll_ext.get(&id).map(|s| f64::from(s.deceleration)).unwrap_or(0.998),
        ),
        "setDirectionalLockEnabled:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.directional_lock = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isDirectionalLockEnabled" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.directional_lock)).unwrap_or(0),
        ),
        "setDelaysContentTouches:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.delays_content = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "delaysContentTouches" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.delays_content)).unwrap_or(1),
        ),
        "setCanCancelContentTouches:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.can_cancel_content = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "canCancelContentTouches" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.can_cancel_content)).unwrap_or(1),
        ),
        "isTracking" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.dragging)).unwrap_or(0),
        ),
        "isDragging" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.dragging)).unwrap_or(0),
        ),
        "isDecelerating" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.decelerating)).unwrap_or(0),
        ),
        "isZooming" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.zooming)).unwrap_or(0),
        ),
        "isZoomBouncing" => dv_int(0),
        "setZoomScale:" | "setZoomScale:animated:" => {
            let z = carg::float(args, 0) as f32;
            let se = rt.wave2.scroll_ext.get(&id).cloned().unwrap_or_default();
            let z = z.clamp(se.minimum_zoom.max(0.01), se.maximum_zoom.max(se.minimum_zoom));
            if let Some(se2) = rt.wave2.scroll_ext.get_mut(&id) {
                se2.zoom = z;
            }
            apply_zoom(rt, id);
            DispatchValue::Void
        }
        "zoomScale" => DispatchValue::Double(
            rt.wave2.scroll_ext.get(&id).map(|s| f64::from(s.zoom)).unwrap_or(1.0),
        ),
        "setMinimumZoomScale:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.minimum_zoom = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "minimumZoomScale" => DispatchValue::Double(
            rt.wave2.scroll_ext.get(&id).map(|s| f64::from(s.minimum_zoom)).unwrap_or(1.0),
        ),
        "setMaximumZoomScale:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.maximum_zoom = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "maximumZoomScale" => DispatchValue::Double(
            rt.wave2.scroll_ext.get(&id).map(|s| f64::from(s.maximum_zoom)).unwrap_or(1.0),
        ),
        "setBouncesZoom:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.bounces_zoom = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "bouncesZoom" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.bounces_zoom)).unwrap_or(1),
        ),
        "zoomToRect:animated:" => {
            let r = carg::rect(args, 0);
            let bounds = view_bounds(rt, id);
            let z = (bounds.size.width / r.size.width.max(1.0)).min(bounds.size.height / r.size.height.max(1.0));
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.zoom = z;
            }
            set_scroll_offset(rt, id, r.origin);
            apply_zoom(rt, id);
            DispatchValue::Void
        }
        "scrollRectToVisible:animated:" => {
            let r = carg::rect(args, 0);
            scroll_rect_visible(rt, id, r);
            rt.wave2.pending_events.push(Wave2Event::ScrollDidScroll { view: id });
            DispatchValue::Void
        }
        "scrollsToTop" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.scrolls_to_top)).unwrap_or(1),
        ),
        "setScrollsToTop:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.scrolls_to_top = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "panGestureRecognizer" => {
            let g = match rt.wave2.scroll_ext.get(&id).and_then(|s| s.pan_gesture) {
                Some(g) => g,
                None => {
                    let g = rt.alloc_aux("UIPanGestureRecognizer");
                    rt.setup_aux_state(g, "UIPanGestureRecognizer");
                    if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                        se.pan_gesture = Some(g);
                    }
                    g
                }
            };
            DispatchValue::Object(g)
        }
        "pinchGestureRecognizer" => {
            let g = match rt.wave2.scroll_ext.get(&id).and_then(|s| s.pinch_gesture) {
                Some(g) => g,
                None => {
                    let g = rt.alloc_aux("UIPinchGestureRecognizer");
                    rt.setup_aux_state(g, "UIPinchGestureRecognizer");
                    if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                        se.pinch_gesture = Some(g);
                    }
                    g
                }
            };
            DispatchValue::Object(g)
        }
        "flashScrollIndicators" => DispatchValue::Void,
        "setKeyboardDismissMode:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.keyboard_dismiss = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "keyboardDismissMode" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| s.keyboard_dismiss).unwrap_or(0),
        ),
        "setRefreshControl:" => {
            let rc = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.scroll_ext.get(&id).and_then(|s| s.refresh_control) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.refresh_control = rc;
            }
            if let Some(rc) = rc {
                add_subview(rt, id, rc, 0);
                let w = view_frame(rt, id).size.width;
                set_view_frame(rt, rc, CGRect::new(0.0, -60.0, w, 60.0));
            }
            DispatchValue::Void
        }
        "refreshControl" => DispatchValue::Object(
            rt.wave2.scroll_ext.get(&id).and_then(|s| s.refresh_control).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setContentInsetAdjustmentBehavior:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.behavior = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "contentInsetAdjustmentBehavior" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| s.behavior).unwrap_or(0),
        ),
        "setAutomaticallyAdjustsScrollIndicatorInsets:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.adjusts_insets = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "automaticallyAdjustsScrollIndicatorInsets" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| i64::from(s.adjusts_insets)).unwrap_or(1),
        ),
        "adjustedContentInsetDidChange" => DispatchValue::Void,
        "setIndexDisplayMode:" => {
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.index_display_mode = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "indexDisplayMode" => dv_int(
            rt.wave2.scroll_ext.get(&id).map(|s| s.index_display_mode).unwrap_or(0),
        ),
        "setIndexBackgroundColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.index_bg = color;
            }
            DispatchValue::Void
        }
        "indexBackgroundColor" => {
            match rt.wave2.scroll_ext.get(&id).and_then(|s| s.index_bg) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setIndexTrackingBackgroundColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.index_tracking_bg = color;
            }
            DispatchValue::Void
        }
        "indexTrackingBackgroundColor" => {
            match rt.wave2.scroll_ext.get(&id).and_then(|s| s.index_tracking_bg) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "touchesShouldBegin:withEvent:inContentView:" => dv_int(1),
        "touchesShouldCancelInContentView:" => dv_int(1),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn apply_zoom(rt: &mut UIKitRuntime, id: ViewId) {
    let z = rt.wave2.scroll_ext.get(&id).map(|s| s.zoom).unwrap_or(1.0);
    let child = view_subviews(rt, id).first().copied();
    if let Some(c) = child {
        rt.view_ext_mut(c).transform = [f64::from(z), 0.0, 0.0, f64::from(z), 0.0, 0.0];
    }
}

fn refresh_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "initWithFrame:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            DispatchValue::Object(id.0 as u64)
        }
        "beginRefreshing" => {
            if let Some(r) = rt.refresh_controls.get_mut(&RefreshControlId(id.0)) {
                r.refreshing = true;
                r.value_changed_count += 1;
            }
            if let Some(re) = rt.wave2.refresh_ext.get_mut(&id) {
                re.refreshing = true;
            }
            set_view_hidden(rt, id, false);
            DispatchValue::Void
        }
        "endRefreshing" => {
            if let Some(r) = rt.refresh_controls.get_mut(&RefreshControlId(id.0)) {
                r.refreshing = false;
            }
            if let Some(re) = rt.wave2.refresh_ext.get_mut(&id) {
                re.refreshing = false;
            }
            DispatchValue::Void
        }
        "isRefreshing" => dv_int(
            rt.wave2.refresh_ext.get(&id).map(|r| i64::from(r.refreshing)).unwrap_or(0),
        ),
        "setAttributedTitle:" => {
            if let Some(re) = rt.wave2.refresh_ext.get_mut(&id) {
                re.attributed_title = Some(carg::attributed(args, 0));
            }
            DispatchValue::Void
        }
        "attributedTitle" => {
            match rt.wave2.refresh_ext.get(&id).and_then(|r| r.attributed_title.clone()) {
                Some(r) => DispatchValue::Attributed(r),
                None => DispatchValue::Object(0),
            }
        }
        "setTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(re) = rt.wave2.refresh_ext.get_mut(&id) {
                re.tint_color = color;
            }
            DispatchValue::Void
        }
        "tintColor" => {
            match rt.wave2.refresh_ext.get(&id).and_then(|r| r.tint_color) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn indicator_style(style: i64) -> ActivityIndicatorStyle {
    match style {
        0 | 101 => ActivityIndicatorStyle::Large,
        _ => ActivityIndicatorStyle::Medium,
    }
}

fn sync_segmented_lib(rt: &mut UIKitRuntime, id: ViewId) {
    let (titles, selected) = match rt.wave2.segmented_ext.get(&id) {
        Some(se) => (
            se.segments.iter().map(|s| s.title.clone().unwrap_or_default()).collect::<Vec<_>>(),
            se.selected,
        ),
        None => return,
    };
    if let Some(sc) = rt.segmented_controls.get_mut(&id) {
        sc.segments = titles;
        sc.selected_segment_index = selected as i32;
    }
}

fn small_control_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let class = view_class(rt, id);
    let v = match selector {
        // UIActivityIndicatorView
        "initWithActivityIndicatorStyle:" => {
            let style = carg::int(args, 0);
            let size = if style == 101 || style == 0 { 37.0 } else { 20.0 };
            set_view_frame(rt, id, CGRect::new(0.0, 0.0, size, size));
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.style = style;
            }
            if let Some(ai) = rt.activity_indicators.get_mut(&id) {
                ai.style = indicator_style(style);
            }
            DispatchValue::Object(id.0 as u64)
        }
        "startAnimating" => {
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.animating = true;
            }
            if let Some(ai) = rt.activity_indicators.get_mut(&id) {
                ai.animating = true;
            }
            set_view_hidden(rt, id, false);
            DispatchValue::Void
        }
        "stopAnimating" => {
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.animating = false;
            }
            if let Some(ai) = rt.activity_indicators.get_mut(&id) {
                ai.animating = false;
            }
            let hides = rt.wave2.indicator_ext.get(&id).map(|i| i.hides_when_stopped).unwrap_or(true);
            if hides {
                set_view_hidden(rt, id, true);
            }
            DispatchValue::Void
        }
        "isAnimating" => dv_int(
            rt.wave2.indicator_ext.get(&id).map(|i| i64::from(i.animating)).unwrap_or(0),
        ),
        "setActivityIndicatorViewStyle:" => {
            let style = carg::int(args, 0);
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.style = style;
            }
            if let Some(ai) = rt.activity_indicators.get_mut(&id) {
                ai.style = indicator_style(style);
            }
            DispatchValue::Void
        }
        "activityIndicatorViewStyle" => dv_int(
            rt.wave2.indicator_ext.get(&id).map(|i| i.style).unwrap_or(2),
        ),
        "setHidesWhenStopped:" => {
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.hides_when_stopped = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "hidesWhenStopped" => dv_int(
            rt.wave2.indicator_ext.get(&id).map(|i| i64::from(i.hides_when_stopped)).unwrap_or(1),
        ),
        "setColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
                ie.color = color;
            }
            DispatchValue::Void
        }
        "color" => {
            match rt.wave2.indicator_ext.get(&id).and_then(|i| i.color) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        // UIProgressView
        "initWithProgressViewStyle:" => {
            let style = carg::int(args, 0);
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.style = style;
            }
            DispatchValue::Object(id.0 as u64)
        }
        "setProgress:" | "setProgress:animated:" => {
            let p = carg::float(args, 0) as f32;
            let p = p.clamp(0.0, 1.0);
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.progress = p;
            }
            if let Some(pv) = rt.progress_views.get_mut(&id) {
                pv.progress = p;
            }
            DispatchValue::Void
        }
        "progress" => DispatchValue::Double(
            rt.wave2.progress_ext.get(&id).map(|p| f64::from(p.progress)).unwrap_or(0.0),
        ),
        "setProgressViewStyle:" => {
            let style = carg::int(args, 0);
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.style = style;
            }
            DispatchValue::Void
        }
        "progressViewStyle" => dv_int(
            rt.wave2.progress_ext.get(&id).map(|p| p.style).unwrap_or(0),
        ),
        "setProgressTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.progress_tint = color;
            }
            DispatchValue::Void
        }
        "progressTintColor" => {
            match rt.wave2.progress_ext.get(&id).and_then(|p| p.progress_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setTrackTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.track_tint = color;
            }
            DispatchValue::Void
        }
        "trackTintColor" => {
            match rt.wave2.progress_ext.get(&id).and_then(|p| p.track_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setProgressImage:" => {
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.progress_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "progressImage" => DispatchValue::Object(
            rt.wave2.progress_ext.get(&id).and_then(|p| p.progress_image).unwrap_or(0),
        ),
        "setTrackImage:" => {
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.track_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "trackImage" => DispatchValue::Object(
            rt.wave2.progress_ext.get(&id).and_then(|p| p.track_image).unwrap_or(0),
        ),
        "setObservedProgress:" => {
            if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
                pe.observed_progress = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "observedProgress" => DispatchValue::Object(
            rt.wave2.progress_ext.get(&id).map(|p| p.observed_progress).unwrap_or(0),
        ),
        "trackRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            if class == "UISlider" {
                dv_rect(RectF { x: b.x, y: b.y + b.h / 2.0 - 2.0, w: b.w, h: 4.0 })
            } else {
                dv_rect(RectF { x: b.x, y: b.y, w: b.w, h: 4.0 })
            }
        }
        "progressRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            let p = rt.wave2.progress_ext.get(&id).map(|x| x.progress).unwrap_or(0.0);
            dv_rect(RectF { x: b.x, y: b.y, w: b.w * p, h: 4.0 })
        }
        // UIPageControl
        "setNumberOfPages:" => {
            let n = carg::int(args, 0).max(0);
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.number_of_pages = n;
                if pe.current_page >= n && n > 0 {
                    pe.current_page = n - 1;
                }
            }
            if let Some(pc) = rt.page_controls.get_mut(&id) {
                pc.number_of_pages = n as u32;
            }
            DispatchValue::Void
        }
        "numberOfPages" => dv_int(
            rt.wave2.page_ext.get(&id).map(|p| p.number_of_pages).unwrap_or(0),
        ),
        "setCurrentPage:" => {
            let n = carg::int(args, 0).max(0);
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.current_page = n;
            }
            if let Some(pc) = rt.page_controls.get_mut(&id) {
                pc.current_page = n as u32;
            }
            DispatchValue::Void
        }
        "currentPage" => dv_int(
            rt.wave2.page_ext.get(&id).map(|p| p.current_page).unwrap_or(0),
        ),
        "setHidesForSinglePage:" => {
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.hides_for_single = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "hidesForSinglePage" => dv_int(
            rt.wave2.page_ext.get(&id).map(|p| i64::from(p.hides_for_single)).unwrap_or(0),
        ),
        "setPageIndicatorTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.page_tint = color;
            }
            DispatchValue::Void
        }
        "pageIndicatorTintColor" => {
            match rt.wave2.page_ext.get(&id).and_then(|p| p.page_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setCurrentPageIndicatorTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.current_tint = color;
            }
            DispatchValue::Void
        }
        "currentPageIndicatorTintColor" => {
            match rt.wave2.page_ext.get(&id).and_then(|p| p.current_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setDefersCurrentPageDisplay:" => {
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.defers = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "defersCurrentPageDisplay" => dv_int(
            rt.wave2.page_ext.get(&id).map(|p| i64::from(p.defers)).unwrap_or(0),
        ),
        "updateCurrentPageDisplay" => DispatchValue::Void,
        "sizeForNumberOfPages:" => {
            let n = carg::int(args, 0).max(0) as f32;
            DispatchValue::Size(CGSize::new(n * 16.0, 7.0))
        }
        "setIndicatorImage:forPage:" => DispatchValue::Void,
        "indicatorImageForPage:" => DispatchValue::Object(0),
        "setPreferredIndicatorImage:" => DispatchValue::Void,
        "preferredIndicatorImage" => DispatchValue::Object(0),
        "setBackgroundStyle:" => {
            if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
                pe.background_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundStyle" => dv_int(
            rt.wave2.page_ext.get(&id).map(|p| p.background_style).unwrap_or(0),
        ),
        "setAllowsContinuousInteraction:" => DispatchValue::Void,
        "allowsContinuousInteraction" => dv_int(1),
        "setDirection:" => DispatchValue::Void,
        "direction" => dv_int(0),
        // UISegmentedControl
        "initWithItems:" => {
            let mut se = SegmentedExt {
                selected: -1,
                ..SegmentedExt::default()
            };
            match args.get(0) {
                Some(DispatchArg::Texts(list)) => {
                    for t in list {
                        se.segments.push(Segment { title: Some(t.clone()), image: None, width: 0.0, enabled: true, content_offset: (0.0, 0.0) });
                    }
                }
                _ => {
                    for it in carg::objects(args, 0) {
                        if rt.wave2.images.contains_key(&it) {
                            se.segments.push(Segment { title: None, image: Some(it), width: 0.0, enabled: true, content_offset: (0.0, 0.0) });
                        } else {
                            se.segments.push(Segment { title: Some(String::new()), image: None, width: 0.0, enabled: true, content_offset: (0.0, 0.0) });
                        }
                    }
                }
            }
            rt.wave2.segmented_ext.insert(id, se);
            sync_segmented_lib(rt, id);
            DispatchValue::Object(id.0 as u64)
        }
        "insertSegmentWithTitle:atIndex:animated:" => {
            let title = carg::text(args, 0);
            let idx = carg::int(args, 1).max(0) as usize;
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                let at = idx.min(se.segments.len());
                se.segments.insert(at, Segment { title: Some(title), image: None, width: 0.0, enabled: true, content_offset: (0.0, 0.0) });
            }
            sync_segmented_lib(rt, id);
            DispatchValue::Void
        }
        "insertSegmentWithImage:atIndex:animated:" => {
            let img = carg::object(args, 0);
            let idx = carg::int(args, 1).max(0) as usize;
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                let at = idx.min(se.segments.len());
                se.segments.insert(at, Segment { title: None, image: Some(img), width: 0.0, enabled: true, content_offset: (0.0, 0.0) });
            }
            sync_segmented_lib(rt, id);
            DispatchValue::Void
        }
        "removeSegmentAtIndex:animated:" => {
            let idx = carg::int(args, 0);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if idx >= 0 && (idx as usize) < se.segments.len() {
                    se.segments.remove(idx as usize);
                    if se.selected == idx {
                        se.selected = -1;
                    } else if se.selected > idx {
                        se.selected -= 1;
                    }
                }
            }
            sync_segmented_lib(rt, id);
            DispatchValue::Void
        }
        "removeAllSegments" => {
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.segments.clear();
                se.selected = -1;
            }
            sync_segmented_lib(rt, id);
            DispatchValue::Void
        }
        "numberOfSegments" => dv_int(
            rt.wave2.segmented_ext.get(&id).map(|s| s.segments.len() as i64).unwrap_or(0),
        ),
        "setTitle:forSegmentAtIndex:" => {
            let t = carg::text(args, 0);
            let idx = carg::int(args, 1);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if let Some(seg) = se.segments.get_mut(idx as usize) {
                    seg.title = Some(t);
                }
            }
            sync_segmented_lib(rt, id);
            DispatchValue::Void
        }
        "titleForSegmentAtIndex:" => {
            let idx = carg::int(args, 0);
            match rt.wave2.segmented_ext.get(&id).and_then(|s| s.segments.get(idx as usize)).and_then(|s| s.title.clone()) {
                Some(t) => DispatchValue::Text(t),
                None => DispatchValue::Object(0),
            }
        }
        "setImage:forSegmentAtIndex:" => {
            let img = carg::object(args, 0);
            let idx = carg::int(args, 1);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if let Some(seg) = se.segments.get_mut(idx as usize) {
                    seg.image = Some(img);
                }
            }
            DispatchValue::Void
        }
        "imageForSegmentAtIndex:" => {
            let idx = carg::int(args, 0);
            DispatchValue::Object(
                rt.wave2.segmented_ext.get(&id).and_then(|s| s.segments.get(idx as usize)).and_then(|s| s.image).unwrap_or(0),
            )
        }
        "setWidth:forSegmentAtIndex:" => {
            let w = carg::float(args, 0) as f32;
            let idx = carg::int(args, 1);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if let Some(seg) = se.segments.get_mut(idx as usize) {
                    seg.width = w;
                }
            }
            DispatchValue::Void
        }
        "widthForSegmentAtIndex:" => {
            let idx = carg::int(args, 0);
            DispatchValue::Double(
                rt.wave2.segmented_ext.get(&id).and_then(|s| s.segments.get(idx as usize)).map(|s| f64::from(s.width)).unwrap_or(0.0),
            )
        }
        "setContentOffset:forSegmentAtIndex:" => {
            let s = carg::size(args, 0);
            let idx = carg::int(args, 1);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if let Some(seg) = se.segments.get_mut(idx as usize) {
                    seg.content_offset = (s.width, s.height);
                }
            }
            DispatchValue::Void
        }
        "contentOffsetForSegmentAtIndex:" => {
            let idx = carg::int(args, 0);
            let o = rt.wave2.segmented_ext.get(&id).and_then(|s| s.segments.get(idx as usize)).map(|s| s.content_offset).unwrap_or((0.0, 0.0));
            DispatchValue::Size(CGSize::new(o.0, o.1))
        }
        "setEnabled:forSegmentAtIndex:" => {
            let b = carg::bool(args, 0);
            let idx = carg::int(args, 1);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                if let Some(seg) = se.segments.get_mut(idx as usize) {
                    seg.enabled = b;
                }
            }
            DispatchValue::Void
        }
        "isEnabledForSegmentAtIndex:" => {
            let idx = carg::int(args, 0);
            dv_int(
                rt.wave2.segmented_ext.get(&id).and_then(|s| s.segments.get(idx as usize)).map(|s| i64::from(s.enabled)).unwrap_or(0),
            )
        }
        "setSelectedSegmentIndex:" => {
            let idx = carg::int(args, 0);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.selected = idx;
            }
            if let Some(sc) = rt.segmented_controls.get_mut(&id) {
                sc.selected_segment_index = idx as i32;
            }
            DispatchValue::Void
        }
        "selectedSegmentIndex" => dv_int(
            rt.wave2.segmented_ext.get(&id).map(|s| s.selected).unwrap_or(-1),
        ),
        "setMomentary:" => {
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.momentary = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isMomentary" => dv_int(
            rt.wave2.segmented_ext.get(&id).map(|s| i64::from(s.momentary)).unwrap_or(0),
        ),
        "setApportionsSegmentWidthsByContent:" => {
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.apportions = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "apportionsSegmentWidthsByContent" => dv_int(
            rt.wave2.segmented_ext.get(&id).map(|s| i64::from(s.apportions)).unwrap_or(0),
        ),
        "setBackgroundImage:forState:barMetrics:" => DispatchValue::Void,
        "backgroundImageForState:barMetrics:" => DispatchValue::Object(0),
        "setDividerImage:forLeftSegmentState:rightSegmentState:barMetrics:" => DispatchValue::Void,
        "dividerImageForLeftSegmentState:rightSegmentState:barMetrics:" => DispatchValue::Object(0),
        "setTitleTextAttributes:forState:" => {
            let attrs = carg::attrs(args, 0);
            let s = carg::int(args, 1) as u64;
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.title_attributes.insert(s, attrs);
            }
            DispatchValue::Void
        }
        "titleTextAttributesForState:" => {
            let s = carg::int(args, 0) as u64;
            match rt.wave2.segmented_ext.get(&id).and_then(|x| x.title_attributes.get(&s).cloned()) {
                Some(a) => DispatchValue::Attrs(a),
                None => DispatchValue::Object(0),
            }
        }
        "setContentPositionAdjustment:forSegmentType:barMetrics:" => DispatchValue::Void,
        "contentPositionAdjustmentForSegmentType:barMetrics:" => DispatchValue::Size(CGSize::new(0.0, 0.0)),
        "setSelectedSegmentTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
                se.selected_tint = color;
            }
            DispatchValue::Void
        }
        "selectedSegmentTintColor" => {
            match rt.wave2.segmented_ext.get(&id).and_then(|s| s.selected_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        // UISlider
        "setValue:" | "setValue:animated:" => {
            let val = carg::float(args, 0) as f32;
            if class == "UISlider" {
                if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                    se.value = val.clamp(se.min, se.max);
                }
                if let Some(sl) = rt.sliders.get_mut(&id) {
                    sl.value = val;
                }
            } else {
                if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                    se.value = f64::from(val).clamp(se.min, se.max);
                }
                if let Some(st) = rt.steppers.get_mut(&id) {
                    st.value = f64::from(val);
                }
            }
            DispatchValue::Void
        }
        "value" => {
            if class == "UISlider" {
                DispatchValue::Double(rt.wave2.slider_ext.get(&id).map(|s| f64::from(s.value)).unwrap_or(0.0))
            } else {
                DispatchValue::Double(rt.wave2.stepper_ext.get(&id).map(|s| s.value).unwrap_or(0.0))
            }
        }
        "setMinimumValue:" => {
            let val = carg::float(args, 0) as f32;
            if class == "UISlider" {
                if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                    se.min = val;
                }
                if let Some(sl) = rt.sliders.get_mut(&id) {
                    sl.minimum_value = val;
                }
            } else {
                if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                    se.min = f64::from(val);
                }
                if let Some(st) = rt.steppers.get_mut(&id) {
                    st.minimum_value = f64::from(val);
                }
            }
            DispatchValue::Void
        }
        "minimumValue" => {
            if class == "UISlider" {
                DispatchValue::Double(rt.wave2.slider_ext.get(&id).map(|s| f64::from(s.min)).unwrap_or(0.0))
            } else {
                DispatchValue::Double(rt.wave2.stepper_ext.get(&id).map(|s| s.min).unwrap_or(0.0))
            }
        }
        "setMaximumValue:" => {
            let val = carg::float(args, 0) as f32;
            if class == "UISlider" {
                if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                    se.max = val;
                }
                if let Some(sl) = rt.sliders.get_mut(&id) {
                    sl.maximum_value = val;
                }
            } else {
                if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                    se.max = f64::from(val);
                }
                if let Some(st) = rt.steppers.get_mut(&id) {
                    st.maximum_value = f64::from(val);
                }
            }
            DispatchValue::Void
        }
        "maximumValue" => {
            if class == "UISlider" {
                DispatchValue::Double(rt.wave2.slider_ext.get(&id).map(|s| f64::from(s.max)).unwrap_or(1.0))
            } else {
                DispatchValue::Double(rt.wave2.stepper_ext.get(&id).map(|s| s.max).unwrap_or(100.0))
            }
        }
        "setContinuous:" => {
            let b = carg::bool(args, 0);
            if class == "UISlider" {
                if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                    se.continuous = b;
                }
                if let Some(sl) = rt.sliders.get_mut(&id) {
                    sl.continuous = b;
                }
            } else if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                se.continuous = b;
            }
            DispatchValue::Void
        }
        "isContinuous" => {
            if class == "UISlider" {
                dv_int(rt.wave2.slider_ext.get(&id).map(|s| i64::from(s.continuous)).unwrap_or(1))
            } else {
                dv_int(rt.wave2.stepper_ext.get(&id).map(|s| i64::from(s.continuous)).unwrap_or(1))
            }
        }
        "setMinimumValueImage:" => {
            if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                se.minimum_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "minimumValueImage" => DispatchValue::Object(
            rt.wave2.slider_ext.get(&id).and_then(|s| s.minimum_image).unwrap_or(0),
        ),
        "setMaximumValueImage:" => {
            if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                se.maximum_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "maximumValueImage" => DispatchValue::Object(
            rt.wave2.slider_ext.get(&id).and_then(|s| s.maximum_image).unwrap_or(0),
        ),
        "setMinimumTrackTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                se.minimum_tint = color;
            }
            DispatchValue::Void
        }
        "minimumTrackTintColor" => {
            match rt.wave2.slider_ext.get(&id).and_then(|s| s.minimum_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setMaximumTrackTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                se.maximum_tint = color;
            }
            DispatchValue::Void
        }
        "maximumTrackTintColor" => {
            match rt.wave2.slider_ext.get(&id).and_then(|s| s.maximum_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setThumbTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if class == "UISlider" {
                if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
                    se.thumb_tint = color;
                }
            } else if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.thumb_tint = color;
            }
            DispatchValue::Void
        }
        "thumbTintColor" => {
            let c = if class == "UISlider" {
                rt.wave2.slider_ext.get(&id).and_then(|s| s.thumb_tint)
            } else {
                rt.wave2.switch_ext.get(&id).and_then(|s| s.thumb_tint)
            };
            match c {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setMinimumTrackImage:forState:" => DispatchValue::Void,
        "minimumTrackImageForState:" => DispatchValue::Object(0),
        "setMaximumTrackImage:forState:" => DispatchValue::Void,
        "maximumTrackImageForState:" => DispatchValue::Object(0),
        "setThumbImage:forState:" => DispatchValue::Void,
        "thumbImageForState:" => DispatchValue::Object(0),
        "currentMinimumTrackImage" => DispatchValue::Object(0),
        "currentMaximumTrackImage" => DispatchValue::Object(0),
        "currentThumbImage" => DispatchValue::Object(0),
        "thumbRectForBounds:trackRect:value:" => {
            let t = rectf_of(carg::rect(args, 1));
            let val = carg::float(args, 2) as f32;
            let se = rt.wave2.slider_ext.get(&id).cloned().unwrap_or_default();
            let frac = if se.max > se.min {
                ((val - se.min) / (se.max - se.min)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            dv_rect(RectF {
                x: t.x + frac * (t.w - 31.0).max(0.0),
                y: t.y + t.h / 2.0 - 15.5,
                w: 31.0,
                h: 31.0,
            })
        }
        "minimumValueImageRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            dv_rect(RectF { x: b.x, y: b.y, w: 0.0, h: b.h })
        }
        "maximumValueImageRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            dv_rect(RectF { x: b.x + b.w, y: b.y, w: 0.0, h: b.h })
        }
        "setIsTrackingEnabled:" => DispatchValue::Void,
        "isTrackingEnabled" => dv_int(1),
        // UISwitch
        "setOn:" | "setOn:animated:" => {
            let b = carg::bool(args, 0);
            if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.on = b;
            }
            if let Some(sw) = rt.switches.get_mut(&id) {
                sw.on = b;
            }
            DispatchValue::Void
        }
        "isOn" | "on" => dv_int(
            rt.wave2.switch_ext.get(&id).map(|s| i64::from(s.on)).unwrap_or(0),
        ),
        "setOnTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.on_tint = color;
            }
            DispatchValue::Void
        }
        "onTintColor" => {
            match rt.wave2.switch_ext.get(&id).and_then(|s| s.on_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setOnImage:" => {
            if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.on_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "onImage" => DispatchValue::Object(
            rt.wave2.switch_ext.get(&id).and_then(|s| s.on_image).unwrap_or(0),
        ),
        "setOffImage:" => {
            if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.off_image = Some(carg::object(args, 0));
            }
            DispatchValue::Void
        }
        "offImage" => DispatchValue::Object(
            rt.wave2.switch_ext.get(&id).and_then(|s| s.off_image).unwrap_or(0),
        ),
        "setPreferredStyle:" => {
            if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
                se.preferred_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "preferredStyle" => dv_int(
            rt.wave2.switch_ext.get(&id).map(|s| s.preferred_style).unwrap_or(0),
        ),
        // UIStepper
        "setStepValue:" => {
            let v = carg::float(args, 0);
            if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                se.step = v;
            }
            if let Some(st) = rt.steppers.get_mut(&id) {
                st.step_value = v;
            }
            DispatchValue::Void
        }
        "stepValue" => DispatchValue::Double(
            rt.wave2.stepper_ext.get(&id).map(|s| s.step).unwrap_or(1.0),
        ),
        "setWraps:" => {
            if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                se.wraps = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "wraps" => dv_int(
            rt.wave2.stepper_ext.get(&id).map(|s| i64::from(s.wraps)).unwrap_or(0),
        ),
        "setAutorepeat:" => {
            if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
                se.autorepeat = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "autorepeat" => dv_int(
            rt.wave2.stepper_ext.get(&id).map(|s| i64::from(s.autorepeat)).unwrap_or(1),
        ),
        "setIncrementImage:forState:" => DispatchValue::Void,
        "incrementImageForState:" => DispatchValue::Object(0),
        "setDecrementImage:forState:" => DispatchValue::Void,
        "decrementImageForState:" => DispatchValue::Object(0),
        "setBackgroundImage:forState:" => DispatchValue::Void,
        "backgroundImageForState:" => DispatchValue::Object(0),
        "setDividerImage:forLeftSegmentState:rightSegmentState:" => DispatchValue::Void,
        "dividerImageForLeftSegmentState:rightSegmentState:" => DispatchValue::Object(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn make_cell(rt: &mut UIKitRuntime, class: &str, reuse: &str, style: i64) -> CellRef {
    // A guest cell class name is not in the host class
    // registry; the host view carries the HLE cell class so
    // class-based routing (textLabel, contentView, ...)
    // reaches the cell dispatch. The guest class name stays
    // in the registration maps for guest-object allocation.
    let effective = if rt.objc.class_id(class).is_some() {
        class
    } else if class.contains("Collection") {
        "UICollectionViewCell"
    } else {
        "UITableViewCell"
    };
    let view = new_view(rt, effective);
    rt.setup_view_state(view, effective);
    if let Some(ce) = rt.wave2.cell_ext.get_mut(&view) {
        ce.reuse_identifier = reuse.to_string();
        ce.cell_style = style;
    }
    set_view_background(rt, view, Some(CGColor::white()));
    CellRef { view, guest_addr: 0 }
}

/// Materialize host cells for every counted row: dequeue or
/// create a cell per (section, row), record it, and attach it
/// as a subview so layout and drawing see it. Cells the data
/// source already supplied (guest cells recorded by the
/// bridge) are kept. Rows beyond the counts return their
/// cells to the reuse pool.
pub fn materialize_table_cells(rt: &mut UIKitRuntime, id: ViewId) {
    let counts = table_counts(rt, id);
    let identifier = rt
        .wave2
        .table_ext
        .get(&id)
        .and_then(|t| t.cell_classes.keys().next().cloned())
        .unwrap_or_else(|| "Cell".to_string());
    let mut wanted: Vec<(usize, usize)> = Vec::new();
    for (section, rows) in counts.iter().enumerate() {
        for row in 0..*rows {
            wanted.push((section, row));
        }
    }
    let stale: Vec<((usize, usize), CellRef)> = match rt.wave2.table_ext.get_mut(&id) {
        Some(te) => {
            let keys: Vec<(usize, usize)> = te.cells.keys().copied().collect();
            let mut stale = Vec::new();
            for key in keys {
                if !wanted.contains(&key) {
                    if let Some(cell) = te.cells.remove(&key) {
                        stale.push((key, cell));
                    }
                }
            }
            stale
        }
        None => return,
    };
    for (_, cell) in stale {
        let ident = rt
            .wave2
            .cell_ext
            .get(&cell.view)
            .map(|c| c.reuse_identifier.clone())
            .unwrap_or_default();
        let _ = rt.remove_view_from_superview(cell.view);
        if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
            te.reuse_pool.entry(ident).or_default().push(cell);
        }
    }
    for (section, row) in wanted {
        let exists = rt
            .wave2
            .table_ext
            .get(&id)
            .map(|t| t.cells.contains_key(&(section, row)))
            .unwrap_or(false);
        if exists {
            continue;
        }
        let cell = dequeue_table_cell(rt, id, &identifier);
        if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
            ce.index_path = Some((section, row));
        }
        if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
            te.cells.insert((section, row), cell.clone());
        }
        let _ = rt.insert_subview(id, cell.view, i64::MAX);
        rt.wave2.queue(Wave2Event::TableWillDisplayCell {
            view: id,
            section,
            row,
        });
    }
}

/// Materialize host cells for every counted item, the
/// collection counterpart of materialize_table_cells.
pub fn materialize_collection_cells(rt: &mut UIKitRuntime, id: ViewId) {
    let counts = collection_counts(rt, id);
    let identifier = rt
        .wave2
        .collection_ext
        .get(&id)
        .and_then(|c| c.cell_classes.keys().next().cloned())
        .unwrap_or_else(|| "Cell".to_string());
    let mut wanted: Vec<(usize, usize)> = Vec::new();
    for (section, items) in counts.iter().enumerate() {
        for item in 0..*items {
            wanted.push((section, item));
        }
    }
    let stale: Vec<((usize, usize), CellRef)> = match rt.wave2.collection_ext.get_mut(&id) {
        Some(ce) => {
            let keys: Vec<(usize, usize)> = ce.cells.keys().copied().collect();
            let mut stale = Vec::new();
            for key in keys {
                if !wanted.contains(&key) {
                    if let Some(cell) = ce.cells.remove(&key) {
                        stale.push((key, cell));
                    }
                }
            }
            stale
        }
        None => return,
    };
    for (_, cell) in stale {
        let ident = rt
            .wave2
            .cell_ext
            .get(&cell.view)
            .map(|c| c.reuse_identifier.clone())
            .unwrap_or_default();
        let _ = rt.remove_view_from_superview(cell.view);
        if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
            ce.reuse_pool.entry(ident).or_default().push(cell);
        }
    }
    for (section, item) in wanted {
        let exists = rt
            .wave2
            .collection_ext
            .get(&id)
            .map(|c| c.cells.contains_key(&(section, item)))
            .unwrap_or(false);
        if exists {
            continue;
        }
        let cell = dequeue_collection_cell(rt, id, &identifier);
        if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
            ce.index_path = Some((section, item));
        }
        if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
            ce.cells.insert((section, item), cell.clone());
        }
        let _ = rt.insert_subview(id, cell.view, i64::MAX);
        rt.wave2.queue(Wave2Event::CollectionWillDisplayCell {
            view: id,
            section,
            item,
        });
    }
}

pub fn dequeue_table_cell(rt: &mut UIKitRuntime, table: ViewId, identifier: &str) -> CellRef {
    let class = rt
        .wave2
        .table_ext
        .get(&table)
        .and_then(|t| t.cell_classes.get(identifier).cloned())
        .unwrap_or_else(|| "UITableViewCell".to_string());
    let pooled = rt
        .wave2
        .table_ext
        .get_mut(&table)
        .and_then(|t| t.reuse_pool.get_mut(identifier).and_then(|v| v.pop()));
    match pooled {
        Some(cell) => {
            prepare_cell_for_reuse(rt, cell.view);
            cell
        }
        None => make_cell(rt, &class, identifier, 0),
    }
}

pub fn prepare_cell_for_reuse(rt: &mut UIKitRuntime, view: ViewId) {
    if let Some(ce) = rt.wave2.cell_ext.get_mut(&view) {
        ce.selected = false;
        ce.highlighted = false;
    }
    if let Some(label) = rt.wave2.cell_ext.get(&view).and_then(|c| c.text_label) {
        if let Some(l) = rt.labels.get_mut(&label) {
            l.text = String::new();
        }
    }
    if let Some(label) = rt.wave2.cell_ext.get(&view).and_then(|c| c.detail_label) {
        if let Some(l) = rt.labels.get_mut(&label) {
            l.text = String::new();
        }
    }
    if let Some(iv) = rt.wave2.cell_ext.get(&view).and_then(|c| c.image_view) {
        if let Some(ie) = rt.wave2.image_view_ext.get_mut(&iv) {
            ie.image = 0;
        }
    }
}

fn table_counts(rt: &UIKitRuntime, id: ViewId) -> Vec<usize> {
    if let Some(te) = rt.wave2.table_ext.get(&id) {
        if !te.counts.is_empty() {
            return te.counts.clone();
        }
    }
    match rt.tables.get(&id) {
        Some(t) => t.sections.iter().map(|s| s.len()).collect(),
        None => vec![],
    }
}

pub fn table_row_height(rt: &UIKitRuntime, id: ViewId, section: usize, row: usize) -> f32 {
    let te = rt.wave2.table_ext.get(&id);
    if let Some(h) = te.and_then(|t| t.row_heights.get(&(section, row)).copied()) {
        return h;
    }
    let h = te.map(|t| t.row_height).unwrap_or(44.0);
    if h == -1.0 || h <= 0.0 {
        let est = te.map(|t| t.estimated_row_height).unwrap_or(0.0);
        return if est > 0.0 { est } else { 44.0 };
    }
    h
}

pub fn table_header_height(rt: &UIKitRuntime, id: ViewId, section: usize) -> f32 {
    let te = rt.wave2.table_ext.get(&id);
    if let Some(h) = te.and_then(|t| t.header_heights.get(&section).copied()) {
        return h;
    }
    let h = te.map(|t| t.section_header_height).unwrap_or(-1.0);
    if h >= 0.0 {
        return h;
    }
    // Automatic: title → 28-ish, view → its height.
    if let Some(view) = te.and_then(|t| t.header_views.get(&section).copied()) {
        if rt.views.contains_key(&view) {
            return view_frame(rt, view).size.height.max(1.0);
        }
    }
    match rt.tables.get(&id).and_then(|t| t.header_titles.get(section).cloned().flatten()) {
        Some(_) => 28.0,
        None => 0.0,
    }
}

pub fn table_footer_height(rt: &UIKitRuntime, id: ViewId, section: usize) -> f32 {
    let te = rt.wave2.table_ext.get(&id);
    if let Some(h) = te.and_then(|t| t.footer_heights.get(&section).copied()) {
        return h;
    }
    let h = te.map(|t| t.section_footer_height).unwrap_or(-1.0);
    if h >= 0.0 {
        return h;
    }
    if let Some(view) = te.and_then(|t| t.footer_views.get(&section).copied()) {
        if rt.views.contains_key(&view) {
            return view_frame(rt, view).size.height.max(1.0);
        }
    }
    match rt.tables.get(&id).and_then(|t| t.footer_titles.get(section).cloned().flatten()) {
        Some(_) => 28.0,
        None => 0.0,
    }
}

pub fn table_rect_for_section(rt: &UIKitRuntime, id: ViewId, section: usize) -> CGRect {
    let counts = table_counts(rt, id);
    let w = view_frame(rt, id).size.width;
    let mut y = 0.0f32;
    if let Some(h) = rt.wave2.table_ext.get(&id).and_then(|t| t.table_header_view) {
        if rt.views.contains_key(&h) {
            y += view_frame(rt, h).size.height;
        }
    }
    for s in 0..counts.len() {
        let hh = table_header_height(rt, id, s);
        let mut sh = hh;
        for r in 0..counts[s] {
            sh += table_row_height(rt, id, s, r);
        }
        sh += table_footer_height(rt, id, s);
        if s == section {
            return CGRect::new(0.0, y, w, sh);
        }
        y += sh;
    }
    CGRect::new(0.0, y, w, 0.0)
}

pub fn table_rect_for_row(rt: &UIKitRuntime, id: ViewId, section: usize, row: usize) -> CGRect {
    let sr = table_rect_for_section(rt, id, section);
    let mut y = sr.origin.y + table_header_height(rt, id, section);
    for r in 0..row {
        y += table_row_height(rt, id, section, r);
    }
    CGRect::new(0.0, y, sr.size.width, table_row_height(rt, id, section, row))
}

pub fn table_index_path_at_point(rt: &UIKitRuntime, id: ViewId, p: coregraphics::CGPoint) -> Option<(usize, usize)> {
    let counts = table_counts(rt, id);
    for s in 0..counts.len() {
        for r in 0..counts[s] {
            let rect = table_rect_for_row(rt, id, s, r);
            if rect.contains(p) {
                return Some((s, r));
            }
        }
    }
    None
}

pub fn layout_table_cells(
    rt: &UIKitRuntime,
    id: ViewId,
    _bounds: CGRect,
    frames: &mut HashMap<ViewId, CGRect>,
) {
    let te = match rt.wave2.table_ext.get(&id) {
        Some(t) => t.clone(),
        None => return,
    };
    if let Some(h) = te.table_header_view {
        if rt.views.contains_key(&h) {
            let height = view_frame(rt, h).size.height;
            let w = view_frame(rt, id).size.width;
            frames.insert(h, CGRect::new(0.0, 0.0, w, height));
        }
    }
    if let Some(f) = te.table_footer_view {
        if rt.views.contains_key(&f) {
            let sr = table_rect_for_section(rt, id, table_counts(rt, id).len().saturating_sub(1));
            let height = view_frame(rt, f).size.height;
            let w = view_frame(rt, id).size.width;
            frames.insert(f, CGRect::new(0.0, sr.origin.y + sr.size.height, w, height));
        }
    }
    for (s, view) in &te.header_views {
        if rt.views.contains_key(view) {
            let sr = table_rect_for_section(rt, id, *s);
            let h = table_header_height(rt, id, *s);
            frames.insert(*view, CGRect::new(0.0, sr.origin.y, sr.size.width, h));
        }
    }
    for (s, view) in &te.footer_views {
        if rt.views.contains_key(view) {
            let sr = table_rect_for_section(rt, id, *s);
            let h = table_footer_height(rt, id, *s);
            frames.insert(
                *view,
                CGRect::new(0.0, sr.origin.y + sr.size.height - h, sr.size.width, h),
            );
        }
    }
    for ((s, r), cell) in &te.cells {
        let rect = table_rect_for_row(rt, id, *s, *r);
        frames.insert(cell.view, rect);
        layout_cell_content(rt, cell.view, rect, frames);
    }
}

pub fn layout_cell_content(
    rt: &UIKitRuntime,
    cell: ViewId,
    rect: CGRect,
    frames: &mut HashMap<ViewId, CGRect>,
) {
    let ce = match rt.wave2.cell_ext.get(&cell) {
        Some(c) => c.clone(),
        None => return,
    };
    let mut content = CGRect::new(0.0, 0.0, rect.size.width, rect.size.height);
    if ce.editing {
        content.origin.x += 40.0;
        content.size.width -= 40.0;
    }
    let accessory_w = if ce.accessory_view.is_some() {
        50.0
    } else if ce.accessory_type != 0 {
        34.0
    } else {
        0.0
    };
    content.size.width -= accessory_w;
    if let Some(cv) = ce.content_view {
        frames.insert(cv, content);
    }
    // Label and image frames are in contentView coordinates:
    // they are subviews of the content view.
    let mut x = 16.0;
    if let Some(iv) = ce.image_view {
        let has_image = rt.wave2.image_view_ext.get(&iv).map(|e| e.image != 0).unwrap_or(false);
        if has_image {
            let sz = (content.size.height - 12.0).max(0.0).min(44.0);
            frames.insert(
                iv,
                CGRect::new(x, (content.size.height - sz) / 2.0, sz, sz),
            );
            x += sz + 12.0;
        } else {
            frames.insert(iv, CGRect::new(x, 0.0, 0.0, 0.0));
        }
    }
    let has_detail = ce
        .detail_label
        .and_then(|l| rt.labels.get(&l))
        .map(|le| !le.text.is_empty())
        .unwrap_or(false);
    if let Some(l) = ce.text_label {
        let h = if has_detail { content.size.height / 2.0 } else { content.size.height };
        frames.insert(l, CGRect::new(x, 0.0, (content.size.width - x).max(0.0), h));
    }
    if let Some(l) = ce.detail_label {
        let h = content.size.height / 2.0;
        frames.insert(
            l,
            CGRect::new(x, h, (content.size.width - x).max(0.0), h),
        );
    }
    if let Some(av) = ce.accessory_view {
        frames.insert(
            av,
            CGRect::new(
                rect.size.width - accessory_w,
                (rect.size.height - 30.0) / 2.0,
                30.0,
                30.0,
            ),
        );
    }
}

fn table_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "initWithFrame:style:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            let style = carg::int(args, 1);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.style = style;
            }
            DispatchValue::Object(id.0 as u64)
        }
        "initWithFrame:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            DispatchValue::Object(id.0 as u64)
        }
        "style" => dv_int(rt.wave2.table_ext.get(&id).map(|t| t.style).unwrap_or(0)),
        "setDataSource:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.data_source = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dataSource" => DispatchValue::Object(rt.wave2.table_ext.get(&id).map(|t| t.data_source).unwrap_or(0)),
        "setDelegate:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.delegate = carg::object(args, 0);
            }
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(rt.wave2.table_ext.get(&id).map(|t| t.delegate).unwrap_or(0)),
        "setPrefetchDataSource:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.prefetch_source = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "prefetchDataSource" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).map(|t| t.prefetch_source).unwrap_or(0),
        ),
        "setIsPrefetchingEnabled:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.prefetching = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isPrefetchingEnabled" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.prefetching)).unwrap_or(1),
        ),
        "registerClass:forCellReuseIdentifier:" => {
            let class = carg::text(args, 0);
            let ident = carg::text(args, 1);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.cell_classes.insert(ident, class);
            }
            DispatchValue::Void
        }
        "registerNib:forCellReuseIdentifier:" => DispatchValue::Void,
        "registerClass:forHeaderFooterViewReuseIdentifier:" => {
            let class = carg::text(args, 0);
            let ident = carg::text(args, 1);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.header_classes.insert(ident, class);
            }
            DispatchValue::Void
        }
        "registerNib:forHeaderFooterViewReuseIdentifier:" => DispatchValue::Void,
        "dequeueReusableCellWithIdentifier:" | "dequeueReusableCellWithIdentifier:forIndexPath:" => {
            let ident = carg::text(args, 0);
            let cell = dequeue_table_cell(rt, id, &ident);
            DispatchValue::Object(cell.view.0 as u64)
        }
        "dequeueReusableHeaderFooterViewWithIdentifier:" => {
            let ident = carg::text(args, 0);
            let class = rt
                .wave2
                .table_ext
                .get(&id)
                .and_then(|t| t.header_classes.get(&ident).cloned())
                .unwrap_or_else(|| "UITableViewHeaderFooterView".to_string());
            let pooled = rt
                .wave2
                .table_ext
                .get_mut(&id)
                .and_then(|t| t.header_pool.get_mut(&ident).and_then(|v| v.pop()));
            let view = match pooled {
                Some(c) => c.view,
                None => {
                    let view = new_view(rt, &class);
                    rt.setup_view_state(view, &class);
                    if let Some(ce) = rt.wave2.cell_ext.get_mut(&view) {
                        ce.reuse_identifier = ident;
                    }
                    view
                }
            };
            DispatchValue::Object(view.0 as u64)
        }
        "reloadData" => {
            rt.wave2.pending_events.push(Wave2Event::ReloadTable { view: id });
            if let Some(t) = rt.tables.get_mut(&id) {
                t.reload_count += 1;
            }
            materialize_table_cells(rt, id);
            DispatchValue::Void
        }
        "numberOfSections" => dv_int(table_counts(rt, id).len() as i64),
        "numberOfRowsInSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            dv_int(table_counts(rt, id).get(s).copied().unwrap_or(0) as i64)
        }
        "rectForSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            let r = table_rect_for_section(rt, id, s);
            dv_rect(RectF { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height })
        }
        "rectForHeaderInSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            let sr = table_rect_for_section(rt, id, s);
            dv_rect(RectF {
                x: sr.origin.x,
                y: sr.origin.y,
                w: sr.size.width,
                h: table_header_height(rt, id, s),
            })
        }
        "rectForFooterInSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            let sr = table_rect_for_section(rt, id, s);
            let h = table_footer_height(rt, id, s);
            dv_rect(RectF {
                x: sr.origin.x,
                y: sr.origin.y + sr.size.height - h,
                w: sr.size.width,
                h,
            })
        }
        "rectForRowAtIndexPath:" => {
            let (s, r) = carg::index_path(args, 0);
            let rect = table_rect_for_row(rt, id, s, r);
            dv_rect(RectF { x: rect.origin.x, y: rect.origin.y, w: rect.size.width, h: rect.size.height })
        }
        "indexPathForRowAtPoint:" => {
            let p = carg::point(args, 0);
            match table_index_path_at_point(rt, id, p) {
                Some((s, r)) => DispatchValue::IndexPath(s as i64, r as i64),
                None => DispatchValue::Object(0),
            }
        }
        "indexPathForCell:" => {
            let cell = carg::object(args, 0);
            let found = rt
                .wave2
                .table_ext
                .get(&id)
                .and_then(|t| t.cells.iter().find(|(_, c)| c.view.0 as u64 == cell).map(|(k, _)| *k));
            match found {
                Some((s, r)) => DispatchValue::IndexPath(s as i64, r as i64),
                None => DispatchValue::Object(0),
            }
        }
        "indexPathsForRowsInRect:" => {
            let rect = carg::rect(args, 0);
            let counts = table_counts(rt, id);
            let mut paths = Vec::new();
            for s in 0..counts.len() {
                for row in 0..counts[s] {
                    if table_rect_for_row(rt, id, s, row).intersects(&rect) {
                        paths.push((s, row));
                    }
                }
            }
            let out: Vec<u64> = paths.iter().map(|(s, r)| make_index_path(rt, *s, *r)).collect();
            DispatchValue::Objects(out)
        }
        "cellForRowAtIndexPath:" => {
            let (s, r) = carg::index_path(args, 0);
            materialize_table_cells(rt, id);
            DispatchValue::Object(
                rt.wave2.table_ext.get(&id).and_then(|t| t.cells.get(&(s, r))).map(|c| c.view.0 as u64).unwrap_or(0),
            )
        }
        "visibleCells" => {
            let offset = scroll_offset(rt, id).y;
            let height = view_frame(rt, id).size.height;
            let view_rect = CGRect::new(0.0, offset, view_frame(rt, id).size.width, height);
            let counts = table_counts(rt, id);
            let mut out = Vec::new();
            if let Some(te) = rt.wave2.table_ext.get(&id) {
                for s in 0..counts.len() {
                    for r in 0..counts[s] {
                        if table_rect_for_row(rt, id, s, r).intersects(&view_rect) {
                            if let Some(c) = te.cells.get(&(s, r)) {
                                out.push(c.view.0 as u64);
                            }
                        }
                    }
                }
            }
            DispatchValue::Objects(out)
        }
        "indexPathsForVisibleRows" => {
            let offset = scroll_offset(rt, id).y;
            let height = view_frame(rt, id).size.height;
            let view_rect = CGRect::new(0.0, offset, view_frame(rt, id).size.width, height);
            let counts = table_counts(rt, id);
            let mut paths = Vec::new();
            for s in 0..counts.len() {
                for r in 0..counts[s] {
                    if table_rect_for_row(rt, id, s, r).intersects(&view_rect) {
                        paths.push((s, r));
                    }
                }
            }
            let out: Vec<u64> = paths.iter().map(|(s, r)| make_index_path(rt, *s, *r)).collect();
            DispatchValue::Objects(out)
        }
        "headerViewForSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            DispatchValue::Object(
                rt.wave2.table_ext.get(&id).and_then(|t| t.header_views.get(&s).copied()).map(|v| v.0 as u64).unwrap_or(0),
            )
        }
        "footerViewForSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            DispatchValue::Object(
                rt.wave2.table_ext.get(&id).and_then(|t| t.footer_views.get(&s).copied()).map(|v| v.0 as u64).unwrap_or(0),
            )
        }
        "scrollToRowAtIndexPath:atScrollPosition:animated:" => {
            let (s, r) = carg::index_path(args, 0);
            let pos = carg::int(args, 1);
            let rect = table_rect_for_row(rt, id, s, r);
            let h = view_frame(rt, id).size.height;
            let off = match pos {
                1 => rect.origin.y,
                2 => rect.origin.y + rect.size.height / 2.0 - h / 2.0,
                3 => rect.origin.y + rect.size.height - h,
                _ => {
                    let cur = scroll_offset(rt, id).y;
                    if rect.origin.y < cur {
                        rect.origin.y
                    } else if rect.origin.y + rect.size.height > cur + h {
                        rect.origin.y + rect.size.height - h
                    } else {
                        cur
                    }
                }
            };
            set_scroll_offset(rt, id, coregraphics::CGPoint::new(0.0, off));
            DispatchValue::Void
        }
        "scrollToNearestSelectedRowAtScrollPosition:animated:" => {
            if let Some((s, r)) = rt.wave2.table_ext.get(&id).and_then(|t| t.selected_rows.first().copied()) {
                let rect = table_rect_for_row(rt, id, s, r);
                set_scroll_offset(rt, id, coregraphics::CGPoint::new(0.0, rect.origin.y));
            }
            DispatchValue::Void
        }
        "beginUpdates" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.updating = true;
            }
            DispatchValue::Void
        }
        "endUpdates" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.updating = false;
            }
            rt.wave2.pending_events.push(Wave2Event::ReloadTable { view: id });
            DispatchValue::Void
        }
        "insertSections:withRowAnimation:" => {
            let secs = carg::objects(args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                for s in secs {
                    te.pending_ops.push(TableOp::InsertSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "deleteSections:withRowAnimation:" => {
            let secs = carg::objects(args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                for s in secs {
                    te.pending_ops.push(TableOp::DeleteSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "reloadSections:withRowAnimation:" => {
            let secs = carg::objects(args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                for s in secs {
                    te.pending_ops.push(TableOp::ReloadSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "moveSection:toSection:" => {
            let a = carg::int(args, 0).max(0) as usize;
            let b = carg::int(args, 1).max(0) as usize;
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.pending_ops.push(TableOp::MoveSection(a, b));
            }
            DispatchValue::Void
        }
        "insertRowsAtIndexPaths:withRowAnimation:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.pending_ops.push(TableOp::InsertRows(paths));
            }
            DispatchValue::Void
        }
        "deleteRowsAtIndexPaths:withRowAnimation:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.pending_ops.push(TableOp::DeleteRows(paths));
            }
            DispatchValue::Void
        }
        "reloadRowsAtIndexPaths:withRowAnimation:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.pending_ops.push(TableOp::ReloadRows(paths));
            }
            DispatchValue::Void
        }
        "moveRowAtIndexPath:toIndexPath:" => {
            let a = carg::index_path(args, 0);
            let b = carg::index_path(args, 1);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.pending_ops.push(TableOp::MoveRow(a, b));
            }
            DispatchValue::Void
        }
        "performBatchUpdates:completion:" => {
            let block = carg::object(args, 0);
            let completion = carg::object(args, 1);
            rt.wave2.pending_events.push(Wave2Event::Animate {
                block,
                completion,
                duration: 0.0,
            });
            rt.wave2.pending_events.push(Wave2Event::ReloadTable { view: id });
            DispatchValue::Void
        }
        "indexPathForSelectedRow" => {
            match rt.wave2.table_ext.get(&id).and_then(|t| t.selected_rows.first().copied()) {
                Some((s, r)) => DispatchValue::IndexPath(s as i64, r as i64),
                None => DispatchValue::Object(0),
            }
        }
        "indexPathsForSelectedRows" => {
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .table_ext
                .get(&id)
                .map(|t| t.selected_rows.clone())
                .unwrap_or_default();
            if paths.is_empty() {
                DispatchValue::Object(0)
            } else {
                let out: Vec<u64> = paths.iter().map(|(s, r)| make_index_path(rt, *s, *r)).collect();
                DispatchValue::Objects(out)
            }
        }
        "selectRowAtIndexPath:animated:scrollPosition:" => {
            let (s, r) = carg::index_path(args, 0);
            let allows = rt.wave2.table_ext.get(&id).map(|t| t.allows_selection).unwrap_or(true);
            let multi = rt.wave2.table_ext.get(&id).map(|t| t.allows_multiple).unwrap_or(false);
            if allows {
                select_table_row(rt, id, s, r, multi);
            }
            DispatchValue::Void
        }
        "deselectRowAtIndexPath:animated:" => {
            let (s, r) = carg::index_path(args, 0);
            deselect_table_row(rt, id, s, r);
            DispatchValue::Void
        }
        "setAllowsSelection:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.allows_selection = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsSelection" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.allows_selection)).unwrap_or(1),
        ),
        "setAllowsMultipleSelection:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.allows_multiple = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsMultipleSelection" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.allows_multiple)).unwrap_or(0),
        ),
        "setAllowsSelectionDuringEditing:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.allows_selection_editing = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsSelectionDuringEditing" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.allows_selection_editing)).unwrap_or(0),
        ),
        "setAllowsMultipleSelectionDuringEditing:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.allows_multiple_editing = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsMultipleSelectionDuringEditing" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.allows_multiple_editing)).unwrap_or(0),
        ),
        "setEditing:animated:" | "setEditing:" => {
            let b = carg::bool(args, 0);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.editing = b;
            }
            if let Some(t) = rt.tables.get_mut(&id) {
                t.editing = b;
            }
            DispatchValue::Void
        }
        "isEditing" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| i64::from(t.editing)).unwrap_or(0),
        ),
        "setSeparatorStyle:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.separator_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "separatorStyle" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| t.separator_style).unwrap_or(1),
        ),
        "setSeparatorColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.separator_color = color.unwrap_or(CGColor::clear());
            }
            DispatchValue::Void
        }
        "separatorColor" => {
            let c = rt.wave2.table_ext.get(&id).map(|t| t.separator_color).unwrap_or(CGColor::clear());
            DispatchValue::Object(rt.register_color(c))
        }
        "setSeparatorInset:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.separator_inset = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "separatorInset" => dv_insets(
            rt.wave2.table_ext.get(&id).map(|t| t.separator_inset).unwrap_or((0.0, 15.0, 0.0, 0.0)),
        ),
        "setSeparatorEffect:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.separator_effect = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "separatorEffect" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).map(|t| t.separator_effect).unwrap_or(0),
        ),
        "setRowHeight:" => {
            let h = carg::float(args, 0) as f32;
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.row_height = h;
            }
            if let Some(t) = rt.tables.get_mut(&id) {
                t.row_height = h;
            }
            DispatchValue::Void
        }
        "rowHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.row_height)).unwrap_or(44.0),
        ),
        "setEstimatedRowHeight:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.estimated_row_height = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "estimatedRowHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.estimated_row_height)).unwrap_or(0.0),
        ),
        "setSectionHeaderHeight:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.section_header_height = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "sectionHeaderHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.section_header_height)).unwrap_or(-1.0),
        ),
        "setSectionFooterHeight:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.section_footer_height = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "sectionFooterHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.section_footer_height)).unwrap_or(-1.0),
        ),
        "setEstimatedSectionHeaderHeight:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.estimated_header_height = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "estimatedSectionHeaderHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.estimated_header_height)).unwrap_or(0.0),
        ),
        "setEstimatedSectionFooterHeight:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.estimated_footer_height = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "estimatedSectionFooterHeight" => DispatchValue::Double(
            rt.wave2.table_ext.get(&id).map(|t| f64::from(t.estimated_footer_height)).unwrap_or(0.0),
        ),
        "setTableHeaderView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.table_ext.get(&id).and_then(|t| t.table_header_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.table_header_view = view;
            }
            if let Some(view) = view {
                add_subview(rt, id, view, 0);
            }
            DispatchValue::Void
        }
        "tableHeaderView" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).and_then(|t| t.table_header_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setTableFooterView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.table_ext.get(&id).and_then(|t| t.table_footer_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.table_footer_view = view;
            }
            if let Some(view) = view {
                let at = view_subviews(rt, id).len();
                add_subview(rt, id, view, at);
            }
            DispatchValue::Void
        }
        "tableFooterView" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).and_then(|t| t.table_footer_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setBackgroundView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.table_ext.get(&id).and_then(|t| t.background_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.background_view = view;
            }
            if let Some(view) = view {
                add_subview(rt, id, view, 0);
            }
            DispatchValue::Void
        }
        "backgroundView" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).and_then(|t| t.background_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setSectionIndexMinimumDisplayRowCount:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.index_min_display = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "sectionIndexMinimumDisplayRowCount" => dv_int(
            rt.wave2.table_ext.get(&id).map(|t| t.index_min_display).unwrap_or(0),
        ),
        "setSectionIndexColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.index_color = color;
            }
            DispatchValue::Void
        }
        "sectionIndexColor" => {
            match rt.wave2.table_ext.get(&id).and_then(|t| t.index_color) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setSectionIndexBackgroundColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.index_bg = color;
            }
            DispatchValue::Void
        }
        "sectionIndexBackgroundColor" => {
            match rt.wave2.table_ext.get(&id).and_then(|t| t.index_bg) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setSectionIndexTrackingBackgroundColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.index_tracking_bg = color;
            }
            DispatchValue::Void
        }
        "sectionIndexTrackingBackgroundColor" => {
            match rt.wave2.table_ext.get(&id).and_then(|t| t.index_tracking_bg) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "reloadSectionIndexTitles" => DispatchValue::Void,
        "setCellLayoutMarginsFollowReadableWidth:" => DispatchValue::Void,
        "cellLayoutMarginsFollowReadableWidth" => dv_int(1),
        "setInsetsContentViewsToSafeArea:" => DispatchValue::Void,
        "insetsContentViewsToSafeArea" => dv_int(1),
        "setRemembersLastFocusedIndexPath:" => DispatchValue::Void,
        "remembersLastFocusedIndexPath" => dv_int(0),
        "setSelectionFollowsFocus:" => DispatchValue::Void,
        "selectionFollowsFocus" => dv_int(0),
        "setDragInteractionEnabled:" => DispatchValue::Void,
        "dragInteractionEnabled" => dv_int(0),
        "setDragDelegate:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.drag_delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dragDelegate" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).map(|t| t.drag_delegate).unwrap_or(0),
        ),
        "setDropDelegate:" => {
            if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
                te.drop_delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dropDelegate" => DispatchValue::Object(
            rt.wave2.table_ext.get(&id).map(|t| t.drop_delegate).unwrap_or(0),
        ),
        "hasActiveDrag" => dv_int(0),
        "hasActiveDrop" => dv_int(0),
        "beginInteractiveMovementForItemAtIndexPath:" => dv_int(0),
        "updateInteractiveMovementTargetPosition:" => DispatchValue::Void,
        "endInteractiveMovement" => DispatchValue::Void,
        "cancelInteractiveMovement" => DispatchValue::Void,
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn select_table_row(rt: &mut UIKitRuntime, id: ViewId, s: usize, r: usize, multi: bool) {
    let te = match rt.wave2.table_ext.get_mut(&id) {
        Some(t) => t,
        None => return,
    };
    let prev: Vec<(usize, usize)> = te.selected_rows.clone();
    if !multi {
        for (ps, pr) in &prev {
            if let Some(cell) = te.cells.get(&(*ps, *pr)).copied() {
                if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
                    ce.selected = false;
                }
            }
        }
        te.selected_rows.clear();
    }
    if !te.selected_rows.contains(&(s, r)) {
        te.selected_rows.push((s, r));
    }
    let cell = te.cells.get(&(s, r)).copied();
    if let Some(cell) = cell {
        if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
            ce.selected = true;
        }
    }
    if let Some(t) = rt.tables.get_mut(&id) {
        t.selected = Some((s, r));
    }
}

pub fn deselect_table_row(rt: &mut UIKitRuntime, id: ViewId, s: usize, r: usize) {
    if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
        te.selected_rows.retain(|p| *p != (s, r));
        let cell = te.cells.get(&(s, r)).copied();
        if let Some(cell) = cell {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
                ce.selected = false;
            }
        }
    }
}

fn cell_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "initWithStyle:reuseIdentifier:" => {
            let style = carg::int(args, 0);
            let reuse = carg::text(args, 1);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.cell_style = style;
                ce.reuse_identifier = reuse;
            }
            DispatchValue::Object(id.0 as u64)
        }
        "initWithCoder:" => DispatchValue::Object(id.0 as u64),
        "initWithFrame:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            DispatchValue::Object(id.0 as u64)
        }
        "reuseIdentifier" => DispatchValue::Text(
            rt.wave2.cell_ext.get(&id).map(|c| c.reuse_identifier.clone()).unwrap_or_default(),
        ),
        "prepareForReuse" => {
            prepare_cell_for_reuse(rt, id);
            DispatchValue::Void
        }
        "contentView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.content_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "textLabel" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.text_label).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "detailTextLabel" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.detail_label).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "imageView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.image_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "backgroundView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.background_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setBackgroundView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.cell_ext.get(&id).and_then(|c| c.background_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.background_view = view;
            }
            if let Some(view) = view {
                add_subview(rt, id, view, 0);
            }
            DispatchValue::Void
        }
        "selectedBackgroundView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.selected_background_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setSelectedBackgroundView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.cell_ext.get(&id).and_then(|c| c.selected_background_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.selected_background_view = view;
            }
            if let Some(view) = view {
                add_subview(rt, id, view, 0);
            }
            DispatchValue::Void
        }
        "multipleSelectionBackgroundView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.multiple_selection_background).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setMultipleSelectionBackgroundView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.multiple_selection_background = view;
            }
            DispatchValue::Void
        }
        "accessoryType" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| c.accessory_type).unwrap_or(0),
        ),
        "setAccessoryType:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.accessory_type = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "accessoryView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.accessory_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setAccessoryView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.cell_ext.get(&id).and_then(|c| c.accessory_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.accessory_view = view;
            }
            if let Some(view) = view {
                let at = view_subviews(rt, id).len();
                add_subview(rt, id, view, at);
            }
            DispatchValue::Void
        }
        "editingAccessoryType" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| c.editing_accessory_type).unwrap_or(0),
        ),
        "setEditingAccessoryType:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.editing_accessory_type = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "editingAccessoryView" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).and_then(|c| c.editing_accessory_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setEditingAccessoryView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.editing_accessory_view = view;
            }
            DispatchValue::Void
        }
        "selectionStyle" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| c.selection_style).unwrap_or(1),
        ),
        "setSelectionStyle:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.selection_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "isSelected" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| i64::from(c.selected)).unwrap_or(0),
        ),
        "setSelected:" | "setSelected:animated:" => {
            let b = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.selected = b;
            }
            DispatchValue::Void
        }
        "isHighlighted" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| i64::from(c.highlighted)).unwrap_or(0),
        ),
        "setHighlighted:" | "setHighlighted:animated:" => {
            let b = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.highlighted = b;
            }
            DispatchValue::Void
        }
        "isEditing" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| i64::from(c.editing)).unwrap_or(0),
        ),
        "setEditing:animated:" => {
            let b = carg::bool(args, 0);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.editing = b;
            }
            DispatchValue::Void
        }
        "showsReorderControl" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| i64::from(c.shows_reorder)).unwrap_or(0),
        ),
        "setShowsReorderControl:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.shows_reorder = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "shouldIndentWhileEditing" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| i64::from(c.should_indent)).unwrap_or(1),
        ),
        "setShouldIndentWhileEditing:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.should_indent = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "indentationLevel" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| c.indentation_level).unwrap_or(0),
        ),
        "setIndentationLevel:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.indentation_level = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "indentationWidth" => DispatchValue::Double(
            rt.wave2.cell_ext.get(&id).map(|c| f64::from(c.indentation_width)).unwrap_or(10.0),
        ),
        "setIndentationWidth:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.indentation_width = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "separatorInset" => dv_insets(
            rt.wave2.cell_ext.get(&id).map(|c| c.separator_inset).unwrap_or((0.0, 15.0, 0.0, 0.0)),
        ),
        "setSeparatorInset:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.separator_inset = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "focusStyle" => dv_int(
            rt.wave2.cell_ext.get(&id).map(|c| c.focus_style).unwrap_or(0),
        ),
        "setFocusStyle:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.focus_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "defaultContentConfiguration" => {
            let cfg = rt.alloc_aux("UIListContentConfiguration");
            let mut lcs = ListContentState::default();
            if let Some(ce) = rt.wave2.cell_ext.get(&id) {
                if let Some(l) = ce.text_label {
                    lcs.text = rt.labels.get(&l).map(|le| le.text.clone());
                }
                if let Some(l) = ce.detail_label {
                    lcs.secondary_text = rt.labels.get(&l).map(|le| le.text.clone());
                }
                if let Some(iv) = ce.image_view {
                    lcs.image = rt.wave2.image_view_ext.get(&iv).map(|e| e.image).filter(|h| *h != 0);
                }
            }
            rt.wave2.list_contents.insert(cfg, lcs);
            DispatchValue::Object(cfg)
        }
        "setContentConfiguration:" => {
            let cfg = carg::object(args, 0);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.content_configuration = cfg;
            }
            apply_content_configuration(rt, id, cfg);
            DispatchValue::Void
        }
        "contentConfiguration" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).map(|c| c.content_configuration).unwrap_or(0),
        ),
        "setBackgroundConfiguration:" => {
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&id) {
                ce.background_configuration = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "backgroundConfiguration" => DispatchValue::Object(
            rt.wave2.cell_ext.get(&id).map(|c| c.background_configuration).unwrap_or(0),
        ),
        "updateConfigurationUsingState:" => DispatchValue::Void,
        "configurationState" => {
            let st = rt.alloc_aux("UICellConfigurationState");
            let selected = rt.wave2.cell_ext.get(&id).map(|c| c.selected).unwrap_or(false);
            let highlighted = rt.wave2.cell_ext.get(&id).map(|c| c.highlighted).unwrap_or(false);
            rt.wave2.cell_states.insert(
                st,
                CellConfigState { selected, highlighted, disabled: false, focused: false, editing: false, swiped: false },
            );
            DispatchValue::Object(st)
        }
        "setAutomaticallyUpdatesContentConfiguration:" => DispatchValue::Void,
        "automaticallyUpdatesContentConfiguration" => dv_int(1),
        "setAutomaticallyUpdatesBackgroundConfiguration:" => DispatchValue::Void,
        "automaticallyUpdatesBackgroundConfiguration" => dv_int(1),
        "updateConfiguration" => DispatchValue::Void,
        "willTransitionToState:" => DispatchValue::Void,
        "didTransitionToState:" => DispatchValue::Void,
        "applyLayoutAttributes:" => {
            let a = carg::object(args, 0);
            if let Some(la) = rt.wave2.layout_attrs.get(&a).cloned() {
                set_view_frame(rt, id, la.frame);
            }
            DispatchValue::Void
        }
        "preferredLayoutAttributesFittingAttributes:" => DispatchValue::Object(carg::object(args, 0)),
        "willDisplaySupplementaryView:" => DispatchValue::Void,
        "didEndDisplayingSupplementaryView:" => DispatchValue::Void,
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn apply_content_configuration(rt: &mut UIKitRuntime, id: ViewId, cfg: u64) {
    let Some(lcs) = rt.wave2.list_contents.get(&cfg).cloned() else {
        return;
    };
    let ce = match rt.wave2.cell_ext.get(&id).cloned() {
        Some(c) => c,
        None => return,
    };
    if let Some(l) = ce.text_label {
        if let Some(le) = rt.labels.get_mut(&l) {
            le.text = lcs.text.clone().unwrap_or_default();
        }
    }
    if let Some(l) = ce.detail_label {
        if let Some(le) = rt.labels.get_mut(&l) {
            le.text = lcs.secondary_text.clone().unwrap_or_default();
        }
    }
    if let Some(iv) = ce.image_view {
        if let Some(ie) = rt.wave2.image_view_ext.get_mut(&iv) {
            ie.image = lcs.image.unwrap_or(0);
        }
    }
}

fn collection_counts(rt: &UIKitRuntime, id: ViewId) -> Vec<usize> {
    if let Some(ce) = rt.wave2.collection_ext.get(&id) {
        if !ce.counts.is_empty() {
            return ce.counts.clone();
        }
    }
    match rt.collections.get(&id) {
        Some(c) => c.sections.iter().map(|s| s.len()).collect(),
        None => vec![],
    }
}

fn collection_item_size(rt: &UIKitRuntime, id: ViewId, s: usize, i: usize) -> CGSize {
    let ce = rt.wave2.collection_ext.get(&id);
    if let Some(sz) = ce.and_then(|c| c.item_sizes.get(&(s, i)).copied()) {
        return sz;
    }
    let layout = ce.and_then(|c| c.layout).and_then(|l| rt.wave2.layouts.get(&l));
    layout.map(|l| l.item_size).unwrap_or(CGSize::new(50.0, 50.0))
}

pub fn layout_collection_cells(
    rt: &UIKitRuntime,
    id: ViewId,
    bounds: CGRect,
    frames: &mut HashMap<ViewId, CGRect>,
) {
    let ce = match rt.wave2.collection_ext.get(&id) {
        Some(c) => c.clone(),
        None => return,
    };
    let layout = ce.layout.and_then(|l| rt.wave2.layouts.get(&l)).cloned().unwrap_or_default();
    let counts = collection_counts(rt, id);
    let w = bounds.size.width.max(1.0);
    let (inset_top, inset_left, inset_bottom, inset_right) = layout.section_inset;
    let horizontal = layout.scroll_direction == 1;
    let mut cursor = 0.0f32;
    let mut max_extent = 0.0f32;
    for s in 0..counts.len() {
        if layout.header_reference_size.height > 0.0 {
            cursor += layout.header_reference_size.height;
        }
        let mut line_pos = 0.0f32;
        let mut line_main = cursor + inset_top;
        let mut line_cross_max = 0.0f32;
        let line_limit = if horizontal { bounds.size.height } else { w };
        for i in 0..counts[s] {
            let sz = collection_item_size(rt, id, s, i);
            let cross = if horizontal { sz.height } else { sz.width };
            let main = if horizontal { sz.width } else { sz.height };
            let avail = line_limit - inset_left - inset_right;
            if line_pos > 0.0 && line_pos + cross > avail {
                line_main += line_cross_max + layout.minimum_line_spacing;
                line_pos = 0.0;
                line_cross_max = 0.0;
            }
            let rect = if horizontal {
                CGRect::new(
                    line_main,
                    inset_top + line_pos,
                    main,
                    cross,
                )
            } else {
                CGRect::new(
                    inset_left + line_pos,
                    line_main,
                    cross,
                    main,
                )
            };
            if let Some(cell) = ce.cells.get(&(s, i)) {
                frames.insert(cell.view, rect);
                layout_cell_content(rt, cell.view, rect, frames);
            }
            line_pos += cross + layout.minimum_interitem_spacing;
            line_cross_max = line_cross_max.max(main);
            if horizontal {
                max_extent = max_extent.max(rect.origin.x + rect.size.width);
            } else {
                max_extent = max_extent.max(rect.origin.y + rect.size.height);
            }
        }
        cursor = line_main + line_cross_max + inset_bottom;
        if layout.footer_reference_size.height > 0.0 {
            cursor += layout.footer_reference_size.height;
        }
        max_extent = max_extent.max(cursor);
    }
    // Supplementary views: headers above their section, footers below.
    for ((kind, s, i), cell) in &ce.supplementary {
        let _ = i;
        if kind == "UICollectionElementKindSectionHeader" && layout.header_reference_size.height > 0.0 {
            let mut y = 0.0f32;
            for ps in 0..*s {
                y += collection_section_height(rt, id, ps, bounds);
            }
            frames.insert(
                cell.view,
                CGRect::new(0.0, y, w, layout.header_reference_size.height),
            );
        }
        if kind == "UICollectionElementKindSectionFooter" && layout.footer_reference_size.height > 0.0 {
            let mut y = 0.0f32;
            for ps in 0..=*s {
                y += collection_section_height(rt, id, ps, bounds);
            }
            y -= layout.footer_reference_size.height;
            frames.insert(
                cell.view,
                CGRect::new(0.0, y, w, layout.footer_reference_size.height),
            );
        }
    }
}

fn collection_section_height(rt: &UIKitRuntime, id: ViewId, s: usize, bounds: CGRect) -> f32 {
    let counts = collection_counts(rt, id);
    if s >= counts.len() {
        return 0.0;
    }
    let layout = rt
        .wave2
        .collection_ext
        .get(&id)
        .and_then(|c| c.layout)
        .and_then(|l| rt.wave2.layouts.get(&l))
        .cloned()
        .unwrap_or_default();
    let w = bounds.size.width.max(1.0);
    let (_, inset_left, _, inset_right) = layout.section_inset;
    let mut h = layout.header_reference_size.height + layout.section_inset.0;
    let mut line_pos = 0.0f32;
    let mut line_max = 0.0f32;
    for i in 0..counts[s] {
        let sz = collection_item_size(rt, id, s, i);
        let avail = w - inset_left - inset_right;
        if line_pos > 0.0 && line_pos + sz.width > avail {
            h += line_max + layout.minimum_line_spacing;
            line_pos = 0.0;
            line_max = 0.0;
        }
        line_pos += sz.width + layout.minimum_interitem_spacing;
        line_max = line_max.max(sz.height);
    }
    h += line_max + layout.section_inset.2 + layout.footer_reference_size.height;
    h
}

pub fn collection_content_size(rt: &UIKitRuntime, id: ViewId, bounds: CGRect) -> CGSize {
    let layout = rt
        .wave2
        .collection_ext
        .get(&id)
        .and_then(|c| c.layout)
        .and_then(|l| rt.wave2.layouts.get(&l))
        .cloned()
        .unwrap_or_default();
    let counts = collection_counts(rt, id);
    let mut total = 0.0f32;
    for s in 0..counts.len() {
        total += collection_section_height(rt, id, s, bounds);
    }
    if layout.scroll_direction == 1 {
        CGSize::new(total.max(bounds.size.width), bounds.size.height)
    } else {
        CGSize::new(bounds.size.width, total.max(bounds.size.height))
    }
}

fn collection_item_rect(rt: &UIKitRuntime, id: ViewId, s: usize, i: usize) -> CGRect {
    let bounds = view_bounds(rt, id);
    let mut frames: HashMap<ViewId, CGRect> = HashMap::new();
    // Compute the rect directly (no cell needed).
    let layout = rt
        .wave2
        .collection_ext
        .get(&id)
        .and_then(|c| c.layout)
        .and_then(|l| rt.wave2.layouts.get(&l))
        .cloned()
        .unwrap_or_default();
    let w = bounds.size.width.max(1.0);
    let (inset_top, inset_left, _, inset_right) = layout.section_inset;
    let mut y = 0.0f32;
    for ps in 0..s {
        y += collection_section_height(rt, id, ps, bounds);
    }
    y += layout.header_reference_size.height + inset_top;
    let mut line_pos = 0.0f32;
    let mut line_y = y;
    let mut line_max = 0.0f32;
    for pi in 0..=i {
        let sz = collection_item_size(rt, id, s, pi);
        let avail = w - inset_left - inset_right;
        if line_pos > 0.0 && line_pos + sz.width > avail {
            line_y += line_max + layout.minimum_line_spacing;
            line_pos = 0.0;
            line_max = 0.0;
        }
        if pi == i {
            return CGRect::new(inset_left + line_pos, line_y, sz.width, sz.height);
        }
        line_pos += sz.width + layout.minimum_interitem_spacing;
        line_max = line_max.max(sz.height);
    }
    let _ = &mut frames;
    CGRect::new(inset_left, line_y, 50.0, 50.0)
}

pub fn make_layout_attrs(
    rt: &mut UIKitRuntime,
    kind: &str,
    section: usize,
    item: usize,
    rect: CGRect,
) -> u64 {
    let a = rt.alloc_aux("UICollectionViewLayoutAttributes");
    rt.wave2.layout_attrs.insert(
        a,
        LayoutAttrState {
            kind: kind.to_string(),
            section,
            item,
            frame: rect,
            center: coregraphics::CGPoint::new(rect.origin.x + rect.size.width / 2.0, rect.origin.y + rect.size.height / 2.0),
            size: rect.size,
            transform: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            transform3d: [0.0; 16],
            alpha: 1.0,
            z_index: 0,
            hidden: false,
        },
    );
    a
}

fn collection_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "initWithFrame:collectionViewLayout:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            let layout = carg::object(args, 1);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.layout = Some(layout);
            }
            if let Some(l) = rt.wave2.layouts.get_mut(&layout) {
                l.collection = id;
            }
            DispatchValue::Object(id.0 as u64)
        }
        "collectionViewLayout" => DispatchValue::Object(
            rt.wave2.collection_ext.get(&id).and_then(|c| c.layout).unwrap_or(0),
        ),
        "setCollectionViewLayout:" | "setCollectionViewLayout:animated:" | "setCollectionViewLayout:animated:completion:" => {
            let layout = carg::object(args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.layout = Some(layout);
            }
            if let Some(l) = rt.wave2.layouts.get_mut(&layout) {
                l.collection = id;
            }
            DispatchValue::Void
        }
        "setDataSource:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.data_source = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dataSource" => DispatchValue::Object(rt.wave2.collection_ext.get(&id).map(|c| c.data_source).unwrap_or(0)),
        "setDelegate:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.delegate = carg::object(args, 0);
            }
            if let Some(se) = rt.wave2.scroll_ext.get_mut(&id) {
                se.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(rt.wave2.collection_ext.get(&id).map(|c| c.delegate).unwrap_or(0)),
        "setPrefetchDataSource:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.prefetch_source = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "prefetchDataSource" => DispatchValue::Object(
            rt.wave2.collection_ext.get(&id).map(|c| c.prefetch_source).unwrap_or(0),
        ),
        "setIsPrefetchingEnabled:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.prefetching = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isPrefetchingEnabled" => dv_int(
            rt.wave2.collection_ext.get(&id).map(|c| i64::from(c.prefetching)).unwrap_or(1),
        ),
        "registerClass:forCellWithReuseIdentifier:" => {
            let class = carg::text(args, 0);
            let ident = carg::text(args, 1);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.cell_classes.insert(ident, class);
            }
            DispatchValue::Void
        }
        "registerNib:forCellWithReuseIdentifier:" => DispatchValue::Void,
        "registerClass:forSupplementaryViewOfKind:withReuseIdentifier:" => {
            let class = carg::text(args, 0);
            let kind = carg::text(args, 1);
            let ident = carg::text(args, 2);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.supplementary_classes.insert(format!("{kind}|{ident}"), class);
            }
            DispatchValue::Void
        }
        "registerNib:forSupplementaryViewOfKind:withReuseIdentifier:" => DispatchValue::Void,
        "dequeueReusableCellWithReuseIdentifier:forIndexPath:" => {
            let ident = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let cell = dequeue_collection_cell(rt, id, &ident);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&cell.view) {
                ce.index_path = Some((s, i));
            }
            DispatchValue::Object(cell.view.0 as u64)
        }
        "dequeueReusableSupplementaryViewOfKind:withReuseIdentifier:forIndexPath:" => {
            let kind = carg::text(args, 0);
            let ident = carg::text(args, 1);
            let (s, i) = carg::index_path(args, 2);
            let class = rt
                .wave2
                .collection_ext
                .get(&id)
                .and_then(|c| c.supplementary_classes.get(&format!("{kind}|{ident}")).cloned())
                .unwrap_or_else(|| "UICollectionReusableView".to_string());
            let view = new_view(rt, &class);
            rt.setup_view_state(view, &class);
            if let Some(ce) = rt.wave2.cell_ext.get_mut(&view) {
                ce.reuse_identifier = ident;
                ce.index_path = Some((s, i));
            }
            DispatchValue::Object(view.0 as u64)
        }
        "reloadData" => {
            rt.wave2.pending_events.push(Wave2Event::ReloadCollection { view: id });
            materialize_collection_cells(rt, id);
            if let Some(c) = rt.collections.get_mut(&id) {
                c.reload_count += 1;
            }
            DispatchValue::Void
        }
        "numberOfSections" => dv_int(collection_counts(rt, id).len() as i64),
        "numberOfItemsInSection:" => {
            let s = carg::int(args, 0).max(0) as usize;
            dv_int(collection_counts(rt, id).get(s).copied().unwrap_or(0) as i64)
        }
        "layoutAttributesForItemAtIndexPath:" => {
            let (s, i) = carg::index_path(args, 0);
            let rect = collection_item_rect(rt, id, s, i);
            DispatchValue::Object(make_layout_attrs(rt, "", s, i, rect))
        }
        "layoutAttributesForSupplementaryElementOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let rect = collection_item_rect(rt, id, s, i);
            DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
        }
        "indexPathForItemAtPoint:" => {
            let p = carg::point(args, 0);
            let counts = collection_counts(rt, id);
            let mut found = None;
            for s in 0..counts.len() {
                for i in 0..counts[s] {
                    if collection_item_rect(rt, id, s, i).contains(p) {
                        found = Some((s, i));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            match found {
                Some((s, i)) => DispatchValue::IndexPath(s as i64, i as i64),
                None => DispatchValue::Object(0),
            }
        }
        "indexPathForCell:" => {
            let cell = carg::object(args, 0);
            let found = rt
                .wave2
                .collection_ext
                .get(&id)
                .and_then(|c| c.cells.iter().find(|(_, v)| v.view.0 as u64 == cell).map(|(k, _)| *k));
            match found {
                Some((s, i)) => DispatchValue::IndexPath(s as i64, i as i64),
                None => DispatchValue::Object(0),
            }
        }
        "cellForItemAtIndexPath:" => {
            let (s, i) = carg::index_path(args, 0);
            materialize_collection_cells(rt, id);
            DispatchValue::Object(
                rt.wave2.collection_ext.get(&id).and_then(|c| c.cells.get(&(s, i))).map(|c| c.view.0 as u64).unwrap_or(0),
            )
        }
        "visibleCells" => {
            let offset = scroll_offset(rt, id).y;
            let height = view_frame(rt, id).size.height;
            let view_rect = CGRect::new(0.0, offset, view_frame(rt, id).size.width, height);
            let counts = collection_counts(rt, id);
            let mut out = Vec::new();
            if let Some(ce) = rt.wave2.collection_ext.get(&id) {
                for s in 0..counts.len() {
                    for i in 0..counts[s] {
                        if collection_item_rect(rt, id, s, i).intersects(&view_rect) {
                            if let Some(c) = ce.cells.get(&(s, i)) {
                                out.push(c.view.0 as u64);
                            }
                        }
                    }
                }
            }
            DispatchValue::Objects(out)
        }
        "indexPathsForVisibleItems" => {
            let offset = scroll_offset(rt, id).y;
            let height = view_frame(rt, id).size.height;
            let view_rect = CGRect::new(0.0, offset, view_frame(rt, id).size.width, height);
            let counts = collection_counts(rt, id);
            let mut paths = Vec::new();
            for s in 0..counts.len() {
                for i in 0..counts[s] {
                    if collection_item_rect(rt, id, s, i).intersects(&view_rect) {
                        paths.push((s, i));
                    }
                }
            }
            let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
            DispatchValue::Objects(out)
        }
        "supplementaryViewForElementKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            DispatchValue::Object(
                rt.wave2
                    .collection_ext
                    .get(&id)
                    .and_then(|c| c.supplementary.get(&(kind, s, i)))
                    .map(|c| c.view.0 as u64)
                    .unwrap_or(0),
            )
        }
        "visibleSupplementaryViewsOfKind:" => {
            let kind = carg::text(args, 0);
            let out: Vec<u64> = rt
                .wave2
                .collection_ext
                .get(&id)
                .map(|c| {
                    c.supplementary
                        .iter()
                        .filter(|((k, _, _), _)| *k == kind)
                        .map(|(_, v)| v.view.0 as u64)
                        .collect()
                })
                .unwrap_or_default();
            DispatchValue::Objects(out)
        }
        "indexPathsForVisibleSupplementaryElementsOfKind:" => {
            let kind = carg::text(args, 0);
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .collection_ext
                .get(&id)
                .map(|c| {
                    c.supplementary
                        .iter()
                        .filter(|((k, _, _), _)| *k == kind)
                        .map(|((_, s, i), _)| (*s, *i))
                        .collect()
                })
                .unwrap_or_default();
            let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
            DispatchValue::Objects(out)
        }
        "scrollToItemAtIndexPath:atScrollPosition:animated:" => {
            let (s, i) = carg::index_path(args, 0);
            let pos = carg::int(args, 1);
            let rect = collection_item_rect(rt, id, s, i);
            let h = view_frame(rt, id).size.height;
            let off = if pos & (1 << 1) != 0 {
                rect.origin.y
            } else if pos & (1 << 2) != 0 {
                rect.origin.y + rect.size.height / 2.0 - h / 2.0
            } else if pos & (1 << 3) != 0 {
                rect.origin.y + rect.size.height - h
            } else {
                rect.origin.y
            };
            set_scroll_offset(rt, id, coregraphics::CGPoint::new(0.0, off));
            DispatchValue::Void
        }
        "insertSections:" => {
            let secs = carg::objects(args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                for s in secs {
                    ce.pending_ops.push(CollectionOp::InsertSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "deleteSections:" => {
            let secs = carg::objects(args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                for s in secs {
                    ce.pending_ops.push(CollectionOp::DeleteSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "reloadSections:" => {
            let secs = carg::objects(args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                for s in secs {
                    ce.pending_ops.push(CollectionOp::ReloadSections(vec![s as usize]));
                }
            }
            DispatchValue::Void
        }
        "moveSection:toSection:" => {
            let a = carg::int(args, 0).max(0) as usize;
            let b = carg::int(args, 1).max(0) as usize;
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::MoveSection(a, b));
            }
            DispatchValue::Void
        }
        "insertItemsAtIndexPaths:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::InsertItems(paths));
            }
            DispatchValue::Void
        }
        "deleteItemsAtIndexPaths:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::DeleteItems(paths));
            }
            DispatchValue::Void
        }
        "reloadItemsAtIndexPaths:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::ReloadItems(paths));
            }
            DispatchValue::Void
        }
        "moveItemAtIndexPath:toIndexPath:" => {
            let a = carg::index_path(args, 0);
            let b = carg::index_path(args, 1);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::MoveItem(a, b));
            }
            DispatchValue::Void
        }
        "performBatchUpdates:completion:" | "performBatchUpdates:completion:mode:" => {
            let block = carg::object(args, 0);
            let completion = carg::object(args, 1);
            rt.wave2.pending_events.push(Wave2Event::Animate {
                block,
                completion,
                duration: 0.0,
            });
            rt.wave2.pending_events.push(Wave2Event::ReloadCollection { view: id });
            DispatchValue::Void
        }
        "reconfigureItemsAtIndexPaths:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.pending_ops.push(CollectionOp::ReloadItems(paths));
            }
            DispatchValue::Void
        }
        "setAllowsSelection:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.allows_selection = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsSelection" => dv_int(
            rt.wave2.collection_ext.get(&id).map(|c| i64::from(c.allows_selection)).unwrap_or(1),
        ),
        "setAllowsMultipleSelection:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.allows_multiple = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsMultipleSelection" => dv_int(
            rt.wave2.collection_ext.get(&id).map(|c| i64::from(c.allows_multiple)).unwrap_or(0),
        ),
        "indexPathsForSelectedItems" => {
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .collection_ext
                .get(&id)
                .map(|c| c.selected_items.clone())
                .unwrap_or_default();
            if paths.is_empty() {
                DispatchValue::Object(0)
            } else {
                let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
                DispatchValue::Objects(out)
            }
        }
        "selectItemAtIndexPath:animated:scrollPosition:" => {
            let (s, i) = carg::index_path(args, 0);
            let allows = rt.wave2.collection_ext.get(&id).map(|c| c.allows_selection).unwrap_or(true);
            let multi = rt.wave2.collection_ext.get(&id).map(|c| c.allows_multiple).unwrap_or(false);
            if allows {
                select_collection_item(rt, id, s, i, multi);
            }
            DispatchValue::Void
        }
        "deselectItemAtIndexPath:animated:" => {
            let (s, i) = carg::index_path(args, 0);
            deselect_collection_item(rt, id, s, i);
            DispatchValue::Void
        }
        "setBackgroundView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(old) = rt.wave2.collection_ext.get(&id).and_then(|c| c.background_view) {
                let _ = rt.remove_view_from_superview(old);
            }
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.background_view = view;
            }
            if let Some(view) = view {
                add_subview(rt, id, view, 0);
            }
            DispatchValue::Void
        }
        "backgroundView" => DispatchValue::Object(
            rt.wave2.collection_ext.get(&id).and_then(|c| c.background_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setRemembersLastFocusedIndexPath:" => DispatchValue::Void,
        "remembersLastFocusedIndexPath" => dv_int(0),
        "setSelectionFollowsFocus:" => DispatchValue::Void,
        "selectionFollowsFocus" => dv_int(0),
        "setDragInteractionEnabled:" => DispatchValue::Void,
        "dragInteractionEnabled" => dv_int(0),
        "setDragDelegate:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.drag_delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dragDelegate" => DispatchValue::Object(
            rt.wave2.collection_ext.get(&id).map(|c| c.drag_delegate).unwrap_or(0),
        ),
        "setDropDelegate:" => {
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.drop_delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dropDelegate" => DispatchValue::Object(
            rt.wave2.collection_ext.get(&id).map(|c| c.drop_delegate).unwrap_or(0),
        ),
        "hasActiveDrag" => dv_int(0),
        "hasActiveDrop" => dv_int(0),
        "beginInteractiveMovementForItemAtIndexPath:" => dv_int(0),
        "updateInteractiveMovementTargetPosition:" => DispatchValue::Void,
        "endInteractiveMovement" => DispatchValue::Void,
        "cancelInteractiveMovement" => DispatchValue::Void,
        "startInteractiveTransitionToCollectionViewLayout:completion:" => {
            let layout = carg::object(args, 0);
            if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
                ce.layout = Some(layout);
            }
            DispatchValue::Object(layout)
        }
        "finishInteractiveTransition" => DispatchValue::Void,
        "cancelInteractiveTransition" => DispatchValue::Void,
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn dequeue_collection_cell(rt: &mut UIKitRuntime, collection: ViewId, identifier: &str) -> CellRef {
    let class = rt
        .wave2
        .collection_ext
        .get(&collection)
        .and_then(|c| c.cell_classes.get(identifier).cloned())
        .unwrap_or_else(|| "UICollectionViewCell".to_string());
    let pooled = rt
        .wave2
        .collection_ext
        .get_mut(&collection)
        .and_then(|c| c.reuse_pool.get_mut(identifier).and_then(|v| v.pop()));
    match pooled {
        Some(cell) => {
            prepare_cell_for_reuse(rt, cell.view);
            cell
        }
        None => make_cell(rt, &class, identifier, 0),
    }
}

pub fn select_collection_item(rt: &mut UIKitRuntime, id: ViewId, s: usize, i: usize, multi: bool) {
    let ce = match rt.wave2.collection_ext.get_mut(&id) {
        Some(c) => c,
        None => return,
    };
    if !multi {
        let prev = ce.selected_items.clone();
        for (ps, pi) in &prev {
            if let Some(cell) = ce.cells.get(&(*ps, *pi)).copied() {
                if let Some(c) = rt.wave2.cell_ext.get_mut(&cell.view) {
                    c.selected = false;
                }
            }
        }
        ce.selected_items.clear();
    }
    if !ce.selected_items.contains(&(s, i)) {
        ce.selected_items.push((s, i));
    }
    let cell = ce.cells.get(&(s, i)).copied();
    if let Some(cell) = cell {
        if let Some(c) = rt.wave2.cell_ext.get_mut(&cell.view) {
            c.selected = true;
        }
    }
    if let Some(c) = rt.collections.get_mut(&id) {
        c.selected = Some((s, i));
    }
}

pub fn deselect_collection_item(rt: &mut UIKitRuntime, id: ViewId, s: usize, i: usize) {
    if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
        ce.selected_items.retain(|p| *p != (s, i));
        let cell = ce.cells.get(&(s, i)).copied();
        if let Some(cell) = cell {
            if let Some(c) = rt.wave2.cell_ext.get_mut(&cell.view) {
                c.selected = false;
            }
        }
    }
}

fn class_handle(rt: &UIKitRuntime, name: &str) -> u64 {
    rt.objc.class_id(name).map(|id| id.0 as u64).unwrap_or(0)
}

fn layout_object_dispatch(
    rt: &mut UIKitRuntime,
    id: u64,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "collectionView" => DispatchValue::Object(
            rt.wave2.layouts.get(&id).map(|l| l.collection.0 as u64).unwrap_or(0),
        ),
        "prepareLayout" => DispatchValue::Void,
        "collectionViewContentSize" => {
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Size(CGSize::new(0.0, 0.0))
            } else {
                let bounds = view_bounds(rt, coll);
                DispatchValue::Size(collection_content_size(rt, coll, bounds))
            }
        }
        "layoutAttributesForElementsInRect:" => {
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            let rect = carg::rect(args, 0);
            let mut out = Vec::new();
            if coll != ViewId(0) {
                let counts = collection_counts(rt, coll);
                for s in 0..counts.len() {
                    for i in 0..counts[s] {
                        let ir = collection_item_rect(rt, coll, s, i);
                        if ir.intersects(&rect) {
                            out.push(make_layout_attrs(rt, "", s, i, ir));
                        }
                    }
                }
            }
            DispatchValue::Objects(out)
        }
        "layoutAttributesForItemAtIndexPath:" => {
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            let (s, i) = carg::index_path(args, 0);
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, "", s, i, rect))
            }
        }
        "layoutAttributesForSupplementaryViewOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "layoutAttributesForDecorationViewOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "shouldInvalidateLayoutForBoundsChange:" => dv_int(1),
        "invalidationContextForBoundsChange:" => {
            let ctx = rt.alloc_aux("UICollectionViewLayoutInvalidationContext");
            rt.wave2.invalidation_contexts.insert(ctx, InvalidationState::default());
            DispatchValue::Object(ctx)
        }
        "shouldInvalidateLayoutForPreferredLayoutAttributes:withOriginalAttributes:" => dv_int(0),
        "invalidationContextForPreferredLayoutAttributes:withOriginalAttributes:" => {
            let ctx = rt.alloc_aux("UICollectionViewLayoutInvalidationContext");
            rt.wave2.invalidation_contexts.insert(ctx, InvalidationState::default());
            DispatchValue::Object(ctx)
        }
        "invalidateLayout" => {
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll != ViewId(0) {
            }
            DispatchValue::Void
        }
        "invalidateLayoutWithContext:" => DispatchValue::Void,
        "prepareForCollectionViewUpdates:" => DispatchValue::Void,
        "finalizeCollectionViewUpdates" => DispatchValue::Void,
        "prepareForAnimatedBoundsChange:" => DispatchValue::Void,
        "finalizeAnimatedBoundsChange" => DispatchValue::Void,
        "prepareForTransitionToLayout:" => DispatchValue::Void,
        "prepareForTransitionFromLayout:" => DispatchValue::Void,
        "finalizeLayoutTransition" => DispatchValue::Void,
        "targetContentOffsetForProposedContentOffset:" => DispatchValue::Point(carg::point(args, 0)),
        "targetContentOffsetForProposedContentOffset:withScrollingVelocity:" => {
            DispatchValue::Point(carg::point(args, 0))
        }
        "targetIndexPathForInteractivelyMovingItem:" => {
            let (s, i) = carg::index_path(args, 0);
            DispatchValue::IndexPath(s as i64, i as i64)
        }
        "targetIndexPathForInteractivelyMovingItem:withPosition:" => {
            let (s, i) = carg::index_path(args, 0);
            DispatchValue::IndexPath(s as i64, i as i64)
        }
        "layoutAttributesForInteractivelyMovingItemAtIndexPath:withTargetPosition:" => {
            let (s, i) = carg::index_path(args, 0);
            let p = carg::point(args, 1);
            DispatchValue::Object(make_layout_attrs(rt, "", s, i, CGRect::new(p.x, p.y, 50.0, 50.0)))
        }
        "invalidationContextForInteractivelyMovingItems:withTargetPosition:previousIndexPaths:previousPosition:" => {
            let ctx = rt.alloc_aux("UICollectionViewLayoutInvalidationContext");
            rt.wave2.invalidation_contexts.insert(ctx, InvalidationState::default());
            DispatchValue::Object(ctx)
        }
        "invalidationContextForEndingInteractiveMovementOfItemsToFinalIndexPaths:previousIndexPaths:movementCancelled:" => {
            let ctx = rt.alloc_aux("UICollectionViewLayoutInvalidationContext");
            rt.wave2.invalidation_contexts.insert(ctx, InvalidationState::default());
            DispatchValue::Object(ctx)
        }
        "initialLayoutAttributesForAppearingItemAtIndexPath:" => {
            let (s, i) = carg::index_path(args, 0);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, "", s, i, rect))
            }
        }
        "finalLayoutAttributesForDisappearingItemAtIndexPath:" => {
            let (s, i) = carg::index_path(args, 0);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, "", s, i, rect))
            }
        }
        "initialLayoutAttributesForAppearingSupplementaryElementOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "finalLayoutAttributesForDisappearingSupplementaryElementOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "initialLayoutAttributesForAppearingDecorationElementOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "finalLayoutAttributesForDisappearingDecorationElementOfKind:atIndexPath:" => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            let coll = rt.wave2.layouts.get(&id).map(|l| l.collection).unwrap_or(ViewId(0));
            if coll == ViewId(0) {
                DispatchValue::Object(0)
            } else {
                let rect = collection_item_rect(rt, coll, s, i);
                DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, rect))
            }
        }
        "registerClass:forDecorationViewOfKind:" => DispatchValue::Void,
        "registerNib:forDecorationViewOfKind:" => DispatchValue::Void,
        "invalidationContextClass" => DispatchValue::Object(class_handle(rt, "UICollectionViewLayoutInvalidationContext")),
        "layoutAttributesClass" => DispatchValue::Object(class_handle(rt, "UICollectionViewLayoutAttributes")),
        // FlowLayout
        "setScrollDirection:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.scroll_direction = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "scrollDirection" => dv_int(
            rt.wave2.layouts.get(&id).map(|l| l.scroll_direction).unwrap_or(0),
        ),
        "setMinimumLineSpacing:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.minimum_line_spacing = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "minimumLineSpacing" => DispatchValue::Double(
            rt.wave2.layouts.get(&id).map(|l| f64::from(l.minimum_line_spacing)).unwrap_or(10.0),
        ),
        "setMinimumInteritemSpacing:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.minimum_interitem_spacing = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "minimumInteritemSpacing" => DispatchValue::Double(
            rt.wave2.layouts.get(&id).map(|l| f64::from(l.minimum_interitem_spacing)).unwrap_or(10.0),
        ),
        "setItemSize:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.item_size = carg::size(args, 0);
            }
            DispatchValue::Void
        }
        "itemSize" => DispatchValue::Size(
            rt.wave2.layouts.get(&id).map(|l| l.item_size).unwrap_or(CGSize::new(50.0, 50.0)),
        ),
        "setEstimatedItemSize:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.estimated_item_size = carg::size(args, 0);
            }
            DispatchValue::Void
        }
        "estimatedItemSize" => DispatchValue::Size(
            rt.wave2.layouts.get(&id).map(|l| l.estimated_item_size).unwrap_or(CGSize::new(0.0, 0.0)),
        ),
        "setSectionInset:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.section_inset = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "sectionInset" => dv_insets(
            rt.wave2.layouts.get(&id).map(|l| l.section_inset).unwrap_or((0.0, 0.0, 0.0, 0.0)),
        ),
        "setHeaderReferenceSize:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.header_reference_size = carg::size(args, 0);
            }
            DispatchValue::Void
        }
        "headerReferenceSize" => DispatchValue::Size(
            rt.wave2.layouts.get(&id).map(|l| l.header_reference_size).unwrap_or(CGSize::new(0.0, 0.0)),
        ),
        "setFooterReferenceSize:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.footer_reference_size = carg::size(args, 0);
            }
            DispatchValue::Void
        }
        "footerReferenceSize" => DispatchValue::Size(
            rt.wave2.layouts.get(&id).map(|l| l.footer_reference_size).unwrap_or(CGSize::new(0.0, 0.0)),
        ),
        "setSectionHeadersPinToVisibleBounds:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.section_headers_pin = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "sectionHeadersPinToVisibleBounds" => dv_int(
            rt.wave2.layouts.get(&id).map(|l| i64::from(l.section_headers_pin)).unwrap_or(0),
        ),
        "setSectionFootersPinToVisibleBounds:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.section_footers_pin = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "sectionFootersPinToVisibleBounds" => dv_int(
            rt.wave2.layouts.get(&id).map(|l| i64::from(l.section_footers_pin)).unwrap_or(0),
        ),
        "setSectionInsetReference:" => {
            if let Some(l) = rt.wave2.layouts.get_mut(&id) {
                l.section = carg::int(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "sectionInsetReference" => dv_int(
            rt.wave2.layouts.get(&id).map(|l| l.section as i64).unwrap_or(0),
        ),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn layout_attrs_dispatch(
    rt: &mut UIKitRuntime,
    id: u64,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "indexPath" => {
            match rt.wave2.layout_attrs.get(&id) {
                Some(a) => DispatchValue::IndexPath(a.section as i64, a.item as i64),
                None => DispatchValue::Object(0),
            }
        }
        "setIndexPath:" => {
            let (s, i) = carg::index_path(args, 0);
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.section = s;
                a.item = i;
            }
            DispatchValue::Void
        }
        "frame" => {
            let r = rt.wave2.layout_attrs.get(&id).map(|a| a.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0));
            dv_rect(RectF { x: r.origin.x, y: r.origin.y, w: r.size.width, h: r.size.height })
        }
        "setFrame:" => {
            let r = carg::rect(args, 0);
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.frame = r;
                a.center = CGPoint::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
                a.size = r.size;
            }
            DispatchValue::Void
        }
        "center" => DispatchValue::Point(
            rt.wave2.layout_attrs.get(&id).map(|a| a.center).unwrap_or(coregraphics::CGPoint::new(0.0, 0.0)),
        ),
        "setCenter:" => {
            let p = carg::point(args, 0);
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.center = p;
                a.frame.origin.x = p.x - a.size.width / 2.0;
                a.frame.origin.y = p.y - a.size.height / 2.0;
            }
            DispatchValue::Void
        }
        "size" => DispatchValue::Size(
            rt.wave2.layout_attrs.get(&id).map(|a| a.size).unwrap_or(CGSize::new(0.0, 0.0)),
        ),
        "setSize:" => {
            let s = carg::size(args, 0);
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.size = s;
                a.frame.size = s;
            }
            DispatchValue::Void
        }
        "bounds" => {
            let s = rt.wave2.layout_attrs.get(&id).map(|a| a.size).unwrap_or(CGSize::new(0.0, 0.0));
            dv_rect(RectF { x: 0.0, y: 0.0, w: s.width, h: s.height })
        }
        "setBounds:" => {
            let r = carg::rect(args, 0);
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.size = r.size;
                a.frame.size = r.size;
            }
            DispatchValue::Void
        }
        "transform" => DispatchValue::Transform(
            rt.wave2.layout_attrs.get(&id).map(|a| a.transform).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
        ),
        "setTransform:" => {
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.transform = carg::transform(args, 0);
            }
            DispatchValue::Void
        }
        "transform3D" => {
            let t = rt.wave2.layout_attrs.get(&id).map(|a| a.transform3d).unwrap_or([0.0; 16]);
            DispatchValue::Data(t.iter().flat_map(|v| v.to_le_bytes()).collect())
        }
        "setTransform3D:" => DispatchValue::Void,
        "alpha" => DispatchValue::Double(
            rt.wave2.layout_attrs.get(&id).map(|a| f64::from(a.alpha)).unwrap_or(1.0),
        ),
        "setAlpha:" => {
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.alpha = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "zIndex" => dv_int(
            rt.wave2.layout_attrs.get(&id).map(|a| a.z_index).unwrap_or(0),
        ),
        "setZIndex:" => {
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.z_index = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "isHidden" => dv_int(
            rt.wave2.layout_attrs.get(&id).map(|a| i64::from(a.hidden)).unwrap_or(0),
        ),
        "setHidden:" => {
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.hidden = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "representedElementKind" => {
            match rt.wave2.layout_attrs.get(&id) {
                Some(a) if !a.kind.is_empty() => DispatchValue::Text(a.kind.clone()),
                _ => DispatchValue::Object(0),
            }
        }
        "setRepresentedElementKind:" => {
            if let Some(a) = rt.wave2.layout_attrs.get_mut(&id) {
                a.kind = carg::text(args, 0);
            }
            DispatchValue::Void
        }
        "representedElementCategory" => {
            let kind = rt.wave2.layout_attrs.get(&id).map(|a| a.kind.clone()).unwrap_or_default();
            dv_int(if kind.is_empty() { 0 } else { 1 })
        }
        "setRepresentedElementCategory:" => DispatchValue::Void,
        "isEqual:" => {
            let other = carg::object(args, 0);
            let eq = match (rt.wave2.layout_attrs.get(&id), rt.wave2.layout_attrs.get(&other)) {
                (Some(a), Some(b)) => a.section == b.section && a.item == b.item && a.kind == b.kind,
                _ => id == other,
            };
            dv_int(i64::from(eq))
        }
        "copyWithZone:" => {
            let a = rt.wave2.layout_attrs.get(&id).cloned().unwrap_or_default();
            let new_id = rt.alloc_aux("UICollectionViewLayoutAttributes");
            rt.wave2.layout_attrs.insert(new_id, a);
            DispatchValue::Object(new_id)
        }
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn invalidation_dispatch(
    rt: &mut UIKitRuntime,
    id: u64,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "invalidateEverything" => dv_int(
            rt.wave2.invalidation_contexts.get(&id).map(|c| i64::from(c.invalidate_everything)).unwrap_or(0),
        ),
        "invalidateDataSourceCounts" => dv_int(
            rt.wave2.invalidation_contexts.get(&id).map(|c| i64::from(c.invalidate_counts)).unwrap_or(0),
        ),
        "invalidatedItemIndexPaths" => {
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .invalidation_contexts
                .get(&id)
                .map(|c| c.invalidated_items.clone())
                .unwrap_or_default();
            if paths.is_empty() {
                DispatchValue::Object(0)
            } else {
                let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
                DispatchValue::Objects(out)
            }
        }
        "invalidatedSupplementaryIndexPaths" => {
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .invalidation_contexts
                .get(&id)
                .map(|c| c.invalidated_supplementary.iter().map(|(_, s, i)| (*s, *i)).collect())
                .unwrap_or_default();
            if paths.is_empty() {
                DispatchValue::Object(0)
            } else {
                let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
                DispatchValue::Objects(out)
            }
        }
        "invalidatedDecorationIndexPaths" => {
            let paths: Vec<(usize, usize)> = rt
                .wave2
                .invalidation_contexts
                .get(&id)
                .map(|c| c.invalidated_decoration.iter().map(|(_, s, i)| (*s, *i)).collect())
                .unwrap_or_default();
            if paths.is_empty() {
                DispatchValue::Object(0)
            } else {
                let out: Vec<u64> = paths.iter().map(|(s, i)| make_index_path(rt, *s, *i)).collect();
                DispatchValue::Objects(out)
            }
        }
        "invalidateItemsAtIndexPaths:" => {
            let paths = carg::index_paths(rt, args, 0);
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                c.invalidated_items.extend(paths);
            }
            DispatchValue::Void
        }
        "invalidateSupplementaryElementsOfKind:atIndexPaths:" => {
            let kind = carg::text(args, 0);
            let paths = carg::index_paths(rt, args, 1);
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                for (s, i) in paths {
                    c.invalidated_supplementary.push((kind.clone(), s, i));
                }
            }
            DispatchValue::Void
        }
        "invalidateDecorationElementsOfKind:atIndexPaths:" => {
            let kind = carg::text(args, 0);
            let paths = carg::index_paths(rt, args, 1);
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                for (s, i) in paths {
                    c.invalidated_decoration.push((kind.clone(), s, i));
                }
            }
            DispatchValue::Void
        }
        "contentOffsetAdjustment" => DispatchValue::Point(
            rt.wave2.invalidation_contexts.get(&id).map(|c| c.content_offset_adjustment).unwrap_or(coregraphics::CGPoint::new(0.0, 0.0)),
        ),
        "setContentOffsetAdjustment:" => {
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                c.content_offset_adjustment = carg::point(args, 0);
            }
            DispatchValue::Void
        }
        "contentSizeAdjustment" => DispatchValue::Size(
            rt.wave2.invalidation_contexts.get(&id).map(|c| c.content_size_adjustment).unwrap_or(CGSize::new(0.0, 0.0)),
        ),
        "setContentSizeAdjustment:" => {
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                c.content_size_adjustment = carg::size(args, 0);
            }
            DispatchValue::Void
        }
        "setInvalidateDataSourceCounts:" => {
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                c.invalidate_counts = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "setInvalidateEverything:" => {
            if let Some(c) = rt.wave2.invalidation_contexts.get_mut(&id) {
                c.invalidate_everything = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

pub fn text_input_has_text(rt: &UIKitRuntime, id: ViewId) -> bool {
    if let Some(tf) = rt.wave2.text_field_ext.get(&id) {
        return !tf.text.is_empty();
    }
    if let Some(tv) = rt.wave2.text_view_ext.get(&id) {
        return !tv.text.is_empty();
    }
    if let Some(sb) = rt.wave2.search_bar_ext.get(&id) {
        return rt.wave2.text_field_ext.get(&sb.text_field).map(|f| !f.text.is_empty()).unwrap_or(false);
    }
    false
}

pub fn text_input_insert(rt: &mut UIKitRuntime, id: ViewId, s: &str) {
    if rt.wave2.text_field_ext.contains_key(&id) {
        let (sel_start, sel_len) = {
            let tf = rt.wave2.text_field_ext.get(&id).unwrap();
            (tf.selected_range.0, tf.selected_range.1)
        };
        let tf = rt.wave2.text_field_ext.get_mut(&id).unwrap();
        let mut chars: Vec<char> = tf.text.chars().collect();
        let start = sel_start.min(chars.len());
        let end = (start + sel_len).min(chars.len());
        chars.splice(start..end, s.chars());
        tf.text = chars.into_iter().collect();
        tf.selected_range = (start + s.chars().count(), 0);
        sync_text_field(rt, id);
        rt.fire_control_events(id, 1 << 17);
        return;
    }
    if rt.wave2.text_view_ext.contains_key(&id) {
        let (sel_start, sel_len) = {
            let tv = rt.wave2.text_view_ext.get(&id).unwrap();
            (tv.selected_range.0, tv.selected_range.1)
        };
        let tv = rt.wave2.text_view_ext.get_mut(&id).unwrap();
        let mut chars: Vec<char> = tv.text.chars().collect();
        let start = sel_start.min(chars.len());
        let end = (start + sel_len).min(chars.len());
        chars.splice(start..end, s.chars());
        tv.text = chars.into_iter().collect();
        tv.selected_range = (start + s.chars().count(), 0);
        sync_text_view(rt, id);
        return;
    }
    if let Some(field) = rt.wave2.search_bar_ext.get(&id).map(|sb| sb.text_field) {
        text_input_insert(rt, field, s);
    }
}

pub fn text_input_delete_backward(rt: &mut UIKitRuntime, id: ViewId) {
    if rt.wave2.text_field_ext.contains_key(&id) {
        let (sel_start, sel_len) = {
            let tf = rt.wave2.text_field_ext.get(&id).unwrap();
            (tf.selected_range.0, tf.selected_range.1)
        };
        let tf = rt.wave2.text_field_ext.get_mut(&id).unwrap();
        let mut chars: Vec<char> = tf.text.chars().collect();
        if sel_len > 0 {
            let start = sel_start.min(chars.len());
            let end = (start + sel_len).min(chars.len());
            chars.splice(start..end, []);
            tf.selected_range = (start, 0);
        } else if sel_start > 0 {
            chars.remove(sel_start - 1);
            tf.selected_range = (sel_start - 1, 0);
        }
        tf.text = chars.into_iter().collect();
        sync_text_field(rt, id);
        rt.fire_control_events(id, 1 << 17);
        return;
    }
    if rt.wave2.text_view_ext.contains_key(&id) {
        let (sel_start, sel_len) = {
            let tv = rt.wave2.text_view_ext.get(&id).unwrap();
            (tv.selected_range.0, tv.selected_range.1)
        };
        let tv = rt.wave2.text_view_ext.get_mut(&id).unwrap();
        let mut chars: Vec<char> = tv.text.chars().collect();
        if sel_len > 0 {
            let start = sel_start.min(chars.len());
            let end = (start + sel_len).min(chars.len());
            chars.splice(start..end, []);
            tv.selected_range = (start, 0);
        } else if sel_start > 0 {
            chars.remove(sel_start - 1);
            tv.selected_range = (sel_start - 1, 0);
        }
        tv.text = chars.into_iter().collect();
        sync_text_view(rt, id);
        return;
    }
    if let Some(field) = rt.wave2.search_bar_ext.get(&id).map(|sb| sb.text_field) {
        text_input_delete_backward(rt, field);
    }
}

fn sync_text_field(rt: &mut UIKitRuntime, id: ViewId) {
    let (text, sel) = match rt.wave2.text_field_ext.get(&id) {
        Some(tf) => (tf.text.clone(), tf.selected_range),
        None => return,
    };
    if let Some(tf) = rt.text_fields.get_mut(&id) {
        tf.text = text;
    }
    let _ = sel;
}

fn sync_text_view(rt: &mut UIKitRuntime, id: ViewId) {
    let (text, storage, editable, range) = match rt.wave2.text_view_ext.get(&id) {
        Some(tv) => (tv.text.clone(), tv.text_storage, tv.editable, tv.selected_range),
        None => return,
    };
    if let Some(tv) = rt.text_views.get_mut(&id) {
        tv.text = text.clone();
        tv.editable = editable;
        tv.selected_range = range;
    }
    if storage != 0 {
        if let Some(st) = rt.wave2.textkit.storages.get_mut(&storage) {
            st.runs = plain_runs(&text);
        }
    }
}

fn make_text_range(rt: &mut UIKitRuntime, start: usize, len: usize) -> u64 {
    let id = rt.alloc_aux("UITextRange");
    rt.wave2.text_ranges.insert(id, (start, len));
    id
}

fn make_text_position(rt: &mut UIKitRuntime, pos: usize) -> u64 {
    let id = rt.alloc_aux("UITextPosition");
    rt.wave2.text_positions.insert(id, pos);
    id
}

fn text_field_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "setText:" => {
            let t = carg::text(args, 0);
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.text = t;
                tf.selected_range = (tf.text.chars().count(), 0);
            }
            sync_text_field(rt, id);
            DispatchValue::Void
        }
        "text" => DispatchValue::Text(
            rt.wave2.text_field_ext.get(&id).map(|f| f.text.clone()).unwrap_or_default(),
        ),
        "setAttributedText:" => {
            let runs = carg::attributed(args, 0);
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.attributed_text = Some(runs.clone());
                tf.text = runs.iter().map(|r| r.text.as_str()).collect();
            }
            sync_text_field(rt, id);
            DispatchValue::Void
        }
        "attributedText" => {
            match rt.wave2.text_field_ext.get(&id).and_then(|f| f.attributed_text.clone()) {
                Some(r) => DispatchValue::Attributed(r),
                None => {
                    let t = rt.wave2.text_field_ext.get(&id).map(|f| f.text.clone()).unwrap_or_default();
                    DispatchValue::Attributed(plain_runs(&t))
                }
            }
        }
        "setPlaceholder:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.placeholder = carg::text(args, 0);
            }
            if let Some(tf) = rt.text_fields.get_mut(&id) {
                tf.placeholder = rt.wave2.text_field_ext.get(&id).map(|f| f.placeholder.clone()).unwrap_or_default();
            }
            DispatchValue::Void
        }
        "placeholder" => DispatchValue::Text(
            rt.wave2.text_field_ext.get(&id).map(|f| f.placeholder.clone()).unwrap_or_default(),
        ),
        "setAttributedPlaceholder:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                let runs = carg::attributed(args, 0);
                tf.placeholder = runs.iter().map(|r| r.text.as_str()).collect();
            }
            DispatchValue::Void
        }
        "attributedPlaceholder" => {
            let t = rt.wave2.text_field_ext.get(&id).map(|f| f.placeholder.clone()).unwrap_or_default();
            DispatchValue::Attributed(plain_runs(&t))
        }
        "setFont:" => {
            let f = carg::object(args, 0);
            if let Some(font) = rt.font(f) {
                if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                    tf.font_size = font.size;
                    tf.font_handle = f;
                    tf.font = font;
                }
            }
            DispatchValue::Void
        }
        "font" => {
            let handle = rt.wave2.text_field_ext.get(&id).map(|f| f.font_handle).unwrap_or(0);
            if handle != 0 {
                DispatchValue::Object(handle)
            } else {
                let font = rt.wave2.text_field_ext.get(&id).map(|f| f.font.clone()).unwrap_or_else(|| CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false));
                DispatchValue::Object(rt.register_font(font))
            }
        }
        "setTextColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.text_color = color.unwrap_or(CGColor::black());
            }
            DispatchValue::Void
        }
        "textColor" => {
            let c = rt.wave2.text_field_ext.get(&id).map(|f| f.text_color).unwrap_or(CGColor::black());
            DispatchValue::Object(rt.register_color(c))
        }
        "setTextAlignment:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.alignment = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "textAlignment" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| f.alignment).unwrap_or(0),
        ),
        "setBorderStyle:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.border_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "borderStyle" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| f.border_style).unwrap_or(0),
        ),
        "setDelegate:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(
            rt.wave2.text_field_ext.get(&id).map(|f| f.delegate).unwrap_or(0),
        ),
        "isEditing" => dv_int(i64::from(rt.first_responder == Some(id))),
        "setClearButtonMode:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.clear_button_mode = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "clearButtonMode" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| f.clear_button_mode).unwrap_or(0),
        ),
        "setLeftView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.left_view = view;
            }
            DispatchValue::Void
        }
        "leftView" => DispatchValue::Object(
            rt.wave2.text_field_ext.get(&id).and_then(|f| f.left_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setLeftViewMode:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.left_view_mode = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "leftViewMode" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| f.left_view_mode).unwrap_or(0),
        ),
        "setRightView:" => {
            let view = vid(rt, carg::object(args, 0));
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.right_view = view;
            }
            DispatchValue::Void
        }
        "rightView" => DispatchValue::Object(
            rt.wave2.text_field_ext.get(&id).and_then(|f| f.right_view).map(|v| v.0 as u64).unwrap_or(0),
        ),
        "setRightViewMode:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.right_view_mode = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "rightViewMode" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| f.right_view_mode).unwrap_or(0),
        ),
        "setClearsOnBeginEditing:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.clears_on_begin = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "clearsOnBeginEditing" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| i64::from(f.clears_on_begin)).unwrap_or(0),
        ),
        "setAdjustsFontSizeToFitWidth:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.adjusts_font = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "adjustsFontSizeToFitWidth" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| i64::from(f.adjusts_font)).unwrap_or(0),
        ),
        "setMinimumFontSize:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.minimum_font_size = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "minimumFontSize" => DispatchValue::Double(
            rt.wave2.text_field_ext.get(&id).map(|f| f64::from(f.minimum_font_size)).unwrap_or(0.0),
        ),
        "setAllowsEditingTextAttributes:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.allows_editing_attrs = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsEditingTextAttributes" => dv_int(
            rt.wave2.text_field_ext.get(&id).map(|f| i64::from(f.allows_editing_attrs)).unwrap_or(0),
        ),
        "setTypingAttributes:" => {
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.typing_attributes = carg::attrs(args, 0);
            }
            DispatchValue::Void
        }
        "typingAttributes" => DispatchValue::Attrs(
            rt.wave2.text_field_ext.get(&id).map(|f| f.typing_attributes.clone()).unwrap_or_default(),
        ),
        "selectedTextRange" => {
            let (s, l) = rt.wave2.text_field_ext.get(&id).map(|f| f.selected_range).unwrap_or((0, 0));
            DispatchValue::Object(make_text_range(rt, s, l))
        }
        "setSelectedTextRange:" => {
            let r = carg::object(args, 0);
            if let Some((s, l)) = rt.wave2.text_ranges.get(&r).copied() {
                if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                    tf.selected_range = (s, l);
                }
            }
            DispatchValue::Void
        }
        "markedTextRange" => DispatchValue::Object(0),
        "beginningOfDocument" => DispatchValue::Object(make_text_position(rt, 0)),
        "endOfDocument" => {
            let n = rt.wave2.text_field_ext.get(&id).map(|f| f.text.chars().count()).unwrap_or(0);
            DispatchValue::Object(make_text_position(rt, n))
        }
        "textRangeFromPosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0);
            DispatchValue::Object(make_text_range(rt, pa.min(pb), pa.max(pb) - pa.min(pb)))
        }
        "positionFromPosition:offset:" => {
            let a = carg::object(args, 0);
            let off = carg::int(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let n = rt.wave2.text_field_ext.get(&id).map(|f| f.text.chars().count()).unwrap_or(0) as i64;
            let np = pa + off;
            if np < 0 || np > n {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Object(make_text_position(rt, np as usize))
            }
        }
        "positionFromPosition:inDirection:offset:" => {
            let a = carg::object(args, 0);
            let off = carg::int(args, 2);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let n = rt.wave2.text_field_ext.get(&id).map(|f| f.text.chars().count()).unwrap_or(0) as i64;
            let np = pa + off;
            if np < 0 || np > n {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Object(make_text_position(rt, np as usize))
            }
        }
        "comparePosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0);
            dv_int(match pa.cmp(&pb) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            })
        }
        "offsetFromPosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0) as i64;
            dv_int(pb - pa)
        }
        "positionWithinRange:farthestInDirection:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            DispatchValue::Object(make_text_position(rt, s + l))
        }
        "characterRangeByExtendingPosition:inDirection:" => {
            let a = carg::object(args, 0);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            DispatchValue::Object(make_text_range(rt, pa, 0))
        }
        "textInRange:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            let t = rt.wave2.text_field_ext.get(&id).map(|f| f.text.clone()).unwrap_or_default();
            DispatchValue::Text(char_substring(&t, s, l))
        }
        "replaceRange:withText:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&id) {
                tf.selected_range = (s, l);
            }
            text_input_insert(rt, id, &carg::text(args, 1));
            DispatchValue::Void
        }
        "hasText" => dv_int(i64::from(text_input_has_text(rt, id))),
        "insertText:" => {
            text_input_insert(rt, id, &carg::text(args, 0));
            DispatchValue::Void
        }
        "deleteBackward" => {
            text_input_delete_backward(rt, id);
            DispatchValue::Void
        }
        "clearButtonRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            dv_rect(RectF { x: b.x + b.w - 24.0, y: b.y + b.h / 2.0 - 10.0, w: 20.0, h: 20.0 })
        }
        "textRectForBounds:" | "editingRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            dv_rect(RectF { x: b.x + 8.0, y: b.y, w: (b.w - 16.0).max(0.0), h: b.h })
        }
        "placeholderRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            dv_rect(RectF { x: b.x + 8.0, y: b.y, w: (b.w - 16.0).max(0.0), h: b.h })
        }
        "leftViewRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            let w = rt.wave2.text_field_ext.get(&id).and_then(|f| f.left_view).map(|v| view_frame(rt, v).size.width).unwrap_or(0.0);
            dv_rect(RectF { x: b.x, y: b.y, w, h: b.h })
        }
        "rightViewRectForBounds:" => {
            let b = rectf_of(carg::rect(args, 0));
            let w = rt.wave2.text_field_ext.get(&id).and_then(|f| f.right_view).map(|v| view_frame(rt, v).size.width).unwrap_or(0.0);
            dv_rect(RectF { x: b.x + b.w - w, y: b.y, w, h: b.h })
        }
        "drawTextInRect:" | "drawPlaceholderInRect:" => DispatchValue::Void,
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn text_view_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "setText:" => {
            let t = carg::text(args, 0);
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.text = t;
            }
            sync_text_view(rt, id);
            DispatchValue::Void
        }
        "text" => DispatchValue::Text(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text.clone()).unwrap_or_default(),
        ),
        "setAttributedText:" => {
            let runs = carg::attributed(args, 0);
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.attributed_text = Some(runs.clone());
                tv.text = runs.iter().map(|r| r.text.as_str()).collect();
            }
            sync_text_view(rt, id);
            DispatchValue::Void
        }
        "attributedText" => {
            match rt.wave2.text_view_ext.get(&id).and_then(|t| t.attributed_text.clone()) {
                Some(r) => DispatchValue::Attributed(r),
                None => {
                    let t = rt.wave2.text_view_ext.get(&id).map(|x| x.text.clone()).unwrap_or_default();
                    DispatchValue::Attributed(plain_runs(&t))
                }
            }
        }
        "setFont:" => {
            let f = carg::object(args, 0);
            if let Some(font) = rt.font(f) {
                if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                    tv.font_size = font.size;
                    tv.font_handle = f;
                    tv.font = font;
                }
            }
            DispatchValue::Void
        }
        "font" => {
            let handle = rt.wave2.text_view_ext.get(&id).map(|t| t.font_handle).unwrap_or(0);
            if handle != 0 {
                DispatchValue::Object(handle)
            } else {
                let font = rt.wave2.text_view_ext.get(&id).map(|t| t.font.clone()).unwrap_or_else(|| CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false));
                DispatchValue::Object(rt.register_font(font))
            }
        }
        "setTextColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.text_color = color.unwrap_or(CGColor::black());
            }
            DispatchValue::Void
        }
        "textColor" => {
            let c = rt.wave2.text_view_ext.get(&id).map(|t| t.text_color).unwrap_or(CGColor::black());
            DispatchValue::Object(rt.register_color(c))
        }
        "setTextAlignment:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.alignment = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "textAlignment" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| t.alignment).unwrap_or(0),
        ),
        "setSelectedRange:" => {
            let r = carg::range(args, 0);
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.selected_range = r;
            }
            sync_text_view(rt, id);
            DispatchValue::Void
        }
        "selectedRange" => {
            let (s, l) = rt.wave2.text_view_ext.get(&id).map(|t| t.selected_range).unwrap_or((0, 0));
            DispatchValue::Range(s as u64, l as u64)
        }
        "setEditable:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.editable = carg::bool(args, 0);
            }
            sync_text_view(rt, id);
            DispatchValue::Void
        }
        "isEditable" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| i64::from(t.editable)).unwrap_or(1),
        ),
        "setSelectable:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.selectable = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isSelectable" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| i64::from(t.selectable)).unwrap_or(1),
        ),
        "setDelegate:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.delegate).unwrap_or(0),
        ),
        "setDataDetectorTypes:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.data_detector = carg::int(args, 0) as u64;
            }
            DispatchValue::Void
        }
        "dataDetectorTypes" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| t.data_detector as i64).unwrap_or(0),
        ),
        "setLinkTextAttributes:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.link_attributes = carg::attrs(args, 0);
            }
            DispatchValue::Void
        }
        "linkTextAttributes" => DispatchValue::Attrs(
            rt.wave2.text_view_ext.get(&id).map(|t| t.link_attributes.clone()).unwrap_or_default(),
        ),
        "setTypingAttributes:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.typing_attributes = carg::attrs(args, 0);
            }
            DispatchValue::Void
        }
        "typingAttributes" => DispatchValue::Attrs(
            rt.wave2.text_view_ext.get(&id).map(|t| t.typing_attributes.clone()).unwrap_or_default(),
        ),
        "setTextContainerInset:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.text_container_inset = carg::insets(args, 0);
            }
            DispatchValue::Void
        }
        "textContainerInset" => dv_insets(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text_container_inset).unwrap_or((8.0, 0.0, 8.0, 0.0)),
        ),
        "setAllowsEditingTextAttributes:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.allows_editing_attrs = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "allowsEditingTextAttributes" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| i64::from(t.allows_editing_attrs)).unwrap_or(0),
        ),
        "setClearsOnInsertion:" => {
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.clears_on_insertion = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "clearsOnInsertion" => dv_int(
            rt.wave2.text_view_ext.get(&id).map(|t| i64::from(t.clears_on_insertion)).unwrap_or(0),
        ),
        "scrollRangeToVisible:" => {
            let (loc, _len) = carg::range(args, 0);
            let text = rt.wave2.text_view_ext.get(&id).map(|t| t.text.clone()).unwrap_or_default();
            let prefix: String = text.chars().take(loc).collect();
            let line = prefix.matches('\n').count() as f32;
            let font = CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false);
            let lh = font.line_height();
            set_scroll_offset(rt, id, coregraphics::CGPoint::new(0.0, line * lh));
            DispatchValue::Void
        }
        "textContainer" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text_container).unwrap_or(0),
        ),
        "layoutManager" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.layout_manager).unwrap_or(0),
        ),
        "textStorage" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text_storage).unwrap_or(0),
        ),
        "textLayoutManager" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text_layout_manager).unwrap_or(0),
        ),
        "textContentStorage" => DispatchValue::Object(
            rt.wave2.text_view_ext.get(&id).map(|t| t.text_content_storage).unwrap_or(0),
        ),
        "selectedTextRange" => {
            let (s, l) = rt.wave2.text_view_ext.get(&id).map(|t| t.selected_range).unwrap_or((0, 0));
            DispatchValue::Object(make_text_range(rt, s, l))
        }
        "setSelectedTextRange:" => {
            let r = carg::object(args, 0);
            if let Some((s, l)) = rt.wave2.text_ranges.get(&r).copied() {
                if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                    tv.selected_range = (s, l);
                }
            }
            sync_text_view(rt, id);
            DispatchValue::Void
        }
        "markedTextRange" => DispatchValue::Object(0),
        "beginningOfDocument" => DispatchValue::Object(make_text_position(rt, 0)),
        "endOfDocument" => {
            let n = rt.wave2.text_view_ext.get(&id).map(|t| t.text.chars().count()).unwrap_or(0);
            DispatchValue::Object(make_text_position(rt, n))
        }
        "textRangeFromPosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0);
            DispatchValue::Object(make_text_range(rt, pa.min(pb), pa.max(pb) - pa.min(pb)))
        }
        "positionFromPosition:offset:" => {
            let a = carg::object(args, 0);
            let off = carg::int(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let n = rt.wave2.text_view_ext.get(&id).map(|t| t.text.chars().count()).unwrap_or(0) as i64;
            let np = pa + off;
            if np < 0 || np > n {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Object(make_text_position(rt, np as usize))
            }
        }
        "positionFromPosition:inDirection:offset:" => {
            let a = carg::object(args, 0);
            let off = carg::int(args, 2);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let n = rt.wave2.text_view_ext.get(&id).map(|t| t.text.chars().count()).unwrap_or(0) as i64;
            let np = pa + off;
            if np < 0 || np > n {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Object(make_text_position(rt, np as usize))
            }
        }
        "comparePosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0);
            dv_int(match pa.cmp(&pb) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            })
        }
        "offsetFromPosition:toPosition:" => {
            let a = carg::object(args, 0);
            let b = carg::object(args, 1);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0) as i64;
            let pb = rt.wave2.text_positions.get(&b).copied().unwrap_or(0) as i64;
            dv_int(pb - pa)
        }
        "positionWithinRange:farthestInDirection:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            DispatchValue::Object(make_text_position(rt, s + l))
        }
        "characterRangeByExtendingPosition:inDirection:" => {
            let a = carg::object(args, 0);
            let pa = rt.wave2.text_positions.get(&a).copied().unwrap_or(0);
            DispatchValue::Object(make_text_range(rt, pa, 0))
        }
        "textInRange:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            let t = rt.wave2.text_view_ext.get(&id).map(|x| x.text.clone()).unwrap_or_default();
            DispatchValue::Text(char_substring(&t, s, l))
        }
        "replaceRange:withText:" => {
            let r = carg::object(args, 0);
            let (s, l) = rt.wave2.text_ranges.get(&r).copied().unwrap_or((0, 0));
            if let Some(tv) = rt.wave2.text_view_ext.get_mut(&id) {
                tv.selected_range = (s, l);
            }
            text_input_insert(rt, id, &carg::text(args, 1));
            DispatchValue::Void
        }
        "hasText" => dv_int(i64::from(text_input_has_text(rt, id))),
        "insertText:" => {
            text_input_insert(rt, id, &carg::text(args, 0));
            DispatchValue::Void
        }
        "deleteBackward" => {
            text_input_delete_backward(rt, id);
            DispatchValue::Void
        }
        "initWithFrame:textContainer:" => {
            set_view_frame(rt, id, carg::rect(args, 0));
            DispatchValue::Object(id.0 as u64)
        }
        "setUsesStandardTextScaling:" => DispatchValue::Void,
        "usesStandardTextScaling" => dv_int(1),
        "setSizingRule:" => DispatchValue::Void,
        "sizingRule" => dv_int(0),
        "setMaximumContentSizeCategory:" => DispatchValue::Void,
        "maximumContentSizeCategory" => DispatchValue::Object(0),
        "setMinimumContentSizeCategory:" => DispatchValue::Void,
        "minimumContentSizeCategory" => DispatchValue::Object(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn search_bar_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let field = rt.wave2.search_bar_ext.get(&id).map(|s| s.text_field).unwrap_or(ViewId(0));
    let v = match selector {
        "setText:" => {
            let t = carg::text(args, 0);
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&field) {
                tf.text = t.clone();
            }
            if let Some(sb) = rt.search_bars.get_mut(&id) {
                sb.text = t;
            }
            DispatchValue::Void
        }
        "text" => DispatchValue::Text(
            rt.wave2.text_field_ext.get(&field).map(|f| f.text.clone()).unwrap_or_default(),
        ),
        "setPlaceholder:" => {
            let t = carg::text(args, 0);
            if let Some(tf) = rt.wave2.text_field_ext.get_mut(&field) {
                tf.placeholder = t.clone();
            }
            if let Some(sb) = rt.search_bars.get_mut(&id) {
                sb.placeholder = t;
            }
            DispatchValue::Void
        }
        "placeholder" => DispatchValue::Text(
            rt.wave2.text_field_ext.get(&field).map(|f| f.placeholder.clone()).unwrap_or_default(),
        ),
        "setPrompt:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.prompt = Some(carg::text(args, 0));
            }
            DispatchValue::Void
        }
        "prompt" => {
            match rt.wave2.search_bar_ext.get(&id).and_then(|s| s.prompt.clone()) {
                Some(p) => DispatchValue::Text(p),
                None => DispatchValue::Object(0),
            }
        }
        "setDelegate:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(
            rt.wave2.search_bar_ext.get(&id).map(|s| s.delegate).unwrap_or(0),
        ),
        "setBarStyle:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.bar_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "barStyle" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| s.bar_style).unwrap_or(0),
        ),
        "setBarTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.bar_tint = color;
            }
            DispatchValue::Void
        }
        "barTintColor" => {
            match rt.wave2.search_bar_ext.get(&id).and_then(|s| s.bar_tint) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setTintColor:" => {
            let c = carg::object(args, 0);
            let color = rt.color(c);
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.tint_color = color;
            }
            DispatchValue::Void
        }
        "tintColor" => {
            match rt.wave2.search_bar_ext.get(&id).and_then(|s| s.tint_color) {
                Some(c) => DispatchValue::Object(rt.register_color(c)),
                None => DispatchValue::Object(0),
            }
        }
        "setShowsCancelButton:" | "setShowsCancelButton:animated:" => {
            let b = carg::bool(args, 0);
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.shows_cancel = b;
            }
            DispatchValue::Void
        }
        "showsCancelButton" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.shows_cancel)).unwrap_or(0),
        ),
        "setShowsBookmarkButton:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.shows_bookmark = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsBookmarkButton" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.shows_bookmark)).unwrap_or(0),
        ),
        "setShowsScopeBar:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.shows_scope_bar = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsScopeBar" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.shows_scope_bar)).unwrap_or(0),
        ),
        "setScopeButtonTitles:" => {
            let titles = carg::texts(args, 0);
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.scope_titles = titles.clone();
            }
            if let Some(sb) = rt.search_bars.get_mut(&id) {
                sb.scope_titles = titles.clone();
            }
            let seg = rt.wave2.search_bar_ext.get(&id).map(|s| s.segmented).unwrap_or(ViewId(0));
            if seg != ViewId(0) {
                if let Some(se) = rt.wave2.segmented_ext.get_mut(&seg) {
                    se.segments = titles
                        .iter()
                        .map(|t| Segment { title: Some(t.clone()), image: None, width: 0.0, enabled: true, content_offset: (0.0, 0.0) })
                        .collect();
                    se.selected = if se.segments.is_empty() { -1 } else { 0 };
                }
            }
            DispatchValue::Void
        }
        "scopeButtonTitles" => {
            let titles = rt.wave2.search_bar_ext.get(&id).map(|s| s.scope_titles.clone()).unwrap_or_default();
            if titles.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Texts(titles)
            }
        }
        "setSelectedScopeButtonIndex:" => {
            let idx = carg::int(args, 0);
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.selected_scope = idx;
            }
            if let Some(sb) = rt.search_bars.get_mut(&id) {
                sb.selected_scope = idx.max(0) as usize;
            }
            let seg = rt.wave2.search_bar_ext.get(&id).map(|s| s.segmented).unwrap_or(ViewId(0));
            if seg != ViewId(0) {
                if let Some(se) = rt.wave2.segmented_ext.get_mut(&seg) {
                    se.selected = idx;
                }
            }
            DispatchValue::Void
        }
        "selectedScopeButtonIndex" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| s.selected_scope).unwrap_or(0),
        ),
        "setShowsSearchResultsButton:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.shows_results = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsSearchResultsButton" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.shows_results)).unwrap_or(0),
        ),
        "setSearchResultsButtonSelected:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.results_selected = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isSearchResultsButtonSelected" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.results_selected)).unwrap_or(0),
        ),
        "searchTextField" => DispatchValue::Object(field.0 as u64),
        "searchFieldBackgroundPositionAdjustment" => DispatchValue::Size(CGSize::new(0.0, 0.0)),
        "setSearchFieldBackgroundPositionAdjustment:" => DispatchValue::Void,
        "searchTextPositionAdjustment" => DispatchValue::Size(CGSize::new(0.0, 0.0)),
        "setSearchTextPositionAdjustment:" => DispatchValue::Void,
        "setSearchFieldBackgroundImage:forState:" => DispatchValue::Void,
        "searchFieldBackgroundImageForState:" => DispatchValue::Object(0),
        "setBackgroundImage:" => DispatchValue::Void,
        "backgroundImage" => DispatchValue::Object(0),
        "setBackgroundImage:forBarPosition:barMetrics:" => DispatchValue::Void,
        "backgroundImageForBarPosition:barMetrics:" => DispatchValue::Object(0),
        "setScopeBarBackgroundImage:" => DispatchValue::Void,
        "scopeBarBackgroundImage" => DispatchValue::Object(0),
        "setTranslucent:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.translucent = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isTranslucent" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| i64::from(s.translucent)).unwrap_or(1),
        ),
        "setSearchBarStyle:" => {
            if let Some(sb) = rt.wave2.search_bar_ext.get_mut(&id) {
                sb.search_bar_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "searchBarStyle" => dv_int(
            rt.wave2.search_bar_ext.get(&id).map(|s| s.search_bar_style).unwrap_or(0),
        ),
        "setImage:forSearchBarIcon:state:" => DispatchValue::Void,
        "imageForSearchBarIcon:state:" => DispatchValue::Object(0),
        "setPositionAdjustment:forSearchBarIcon:" => DispatchValue::Void,
        "positionAdjustmentForSearchBarIcon:" => DispatchValue::Size(CGSize::new(0.0, 0.0)),
        "setScopeBarButtonTitleTextAttributes:forState:" => DispatchValue::Void,
        "scopeBarButtonTitleTextAttributesForState:" => DispatchValue::Object(0),
        "setScopeBarButtonBackgroundImage:forState:" => DispatchValue::Void,
        "scopeBarButtonBackgroundImageForState:" => DispatchValue::Object(0),
        "setScopeBarButtonDividerImage:forLeftSegmentState:rightSegmentState:" => DispatchValue::Void,
        "scopeBarButtonDividerImageForLeftSegmentState:rightSegmentState:" => DispatchValue::Object(0),
        "setSearchTextFieldBackgroundColor:" => DispatchValue::Void,
        "searchTextFieldBackgroundColor" => DispatchValue::Object(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn picker_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "setDataSource:" => {
            if let Some(pe) = rt.wave2.picker_ext.get_mut(&id) {
                pe.data_source = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "dataSource" => DispatchValue::Object(
            rt.wave2.picker_ext.get(&id).map(|p| p.data_source).unwrap_or(0),
        ),
        "setDelegate:" => {
            if let Some(pe) = rt.wave2.picker_ext.get_mut(&id) {
                pe.delegate = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "delegate" => DispatchValue::Object(
            rt.wave2.picker_ext.get(&id).map(|p| p.delegate).unwrap_or(0),
        ),
        "setShowsSelectionIndicator:" => {
            if let Some(pe) = rt.wave2.picker_ext.get_mut(&id) {
                pe.shows_indicator = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "showsSelectionIndicator" => dv_int(
            rt.wave2.picker_ext.get(&id).map(|p| i64::from(p.shows_indicator)).unwrap_or(0),
        ),
        "numberOfComponents" => dv_int(
            rt.wave2.picker_ext.get(&id).map(|p| p.component_counts.len() as i64).unwrap_or(0),
        ),
        "numberOfRowsInComponent:" => {
            let c = carg::int(args, 0).max(0) as usize;
            dv_int(
                rt.wave2.picker_ext.get(&id).and_then(|p| p.component_counts.get(c).copied()).unwrap_or(0) as i64,
            )
        }
        "rowSizeForComponent:" => DispatchValue::Size(CGSize::new(0.0, 30.0)),
        "viewForRow:forComponent:" => DispatchValue::Object(0),
        "reloadAllComponents" => {
            rt.wave2.pending_events.push(Wave2Event::ReloadPicker { view: id });
            DispatchValue::Void
        }
        "reloadComponent:" => {
            rt.wave2.pending_events.push(Wave2Event::ReloadPicker { view: id });
            DispatchValue::Void
        }
        "selectRow:inComponent:animated:" => {
            let row = carg::int(args, 0);
            let comp = carg::int(args, 1).max(0) as usize;
            if let Some(pe) = rt.wave2.picker_ext.get_mut(&id) {
                if comp >= pe.selected.len() {
                    pe.selected.resize(comp + 1, 0);
                }
                pe.selected[comp] = row;
            }
            if let Some(pv) = rt.pickers.get_mut(&id) {
                if comp >= pv.selected_rows.len() {
                    pv.selected_rows.resize(comp + 1, 0);
                }
                pv.selected_rows[comp] = row as i32;
            }
            DispatchValue::Void
        }
        "selectedRowInComponent:" => {
            let c = carg::int(args, 0).max(0) as usize;
            dv_int(
                rt.wave2.picker_ext.get(&id).and_then(|p| p.selected.get(c).copied()).unwrap_or(0),
            )
        }
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn date_picker_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "setDate:" | "setDate:animated:" => {
            let val = carg::float(args, 0) as i64;
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.date = val;
            }
            if let Some(dp) = rt.date_pickers.get_mut(&id) {
                dp.date = val;
            }
            DispatchValue::Void
        }
        "date" => {
            let d = rt.wave2.date_ext.get(&id).map(|x| x.date).unwrap_or(0);
            DispatchValue::Date(d as f64)
        }
        "setDatePickerMode:" => {
            let mode = carg::int(args, 0);
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.mode = mode;
            }
            if let Some(dp) = rt.date_pickers.get_mut(&id) {
                dp.mode = match mode {
                    0 => UIDatePickerMode::Time,
                    2 => UIDatePickerMode::DateAndTime,
                    3 => UIDatePickerMode::CountDownTimer,
                    _ => UIDatePickerMode::Date,
                };
            }
            DispatchValue::Void
        }
        "datePickerMode" => dv_int(
            rt.wave2.date_ext.get(&id).map(|d| d.mode).unwrap_or(1),
        ),
        "setMinimumDate:" => {
            let t = carg::float(args, 0) as i64;
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.minimum = Some(t);
                if de.date < t {
                    de.date = t;
                }
            }
            if let Some(dp) = rt.date_pickers.get_mut(&id) {
                dp.minimum_date = Some(t);
            }
            DispatchValue::Void
        }
        "minimumDate" => {
            match rt.wave2.date_ext.get(&id).and_then(|d| d.minimum) {
                Some(d) => DispatchValue::Date(d as f64),
                None => DispatchValue::Object(0),
            }
        }
        "setMaximumDate:" => {
            let t = carg::float(args, 0) as i64;
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.maximum = Some(t);
                if de.date > t {
                    de.date = t;
                }
            }
            if let Some(dp) = rt.date_pickers.get_mut(&id) {
                dp.maximum_date = Some(t);
            }
            DispatchValue::Void
        }
        "maximumDate" => {
            match rt.wave2.date_ext.get(&id).and_then(|d| d.maximum) {
                Some(d) => DispatchValue::Date(d as f64),
                None => DispatchValue::Object(0),
            }
        }
        "setCountDownDuration:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.count_down = carg::float(args, 0);
            }
            DispatchValue::Void
        }
        "countDownDuration" => DispatchValue::Double(
            rt.wave2.date_ext.get(&id).map(|d| d.count_down).unwrap_or(0.0),
        ),
        "setMinuteInterval:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.minute_interval = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "minuteInterval" => dv_int(
            rt.wave2.date_ext.get(&id).map(|d| d.minute_interval).unwrap_or(1),
        ),
        "setCalendar:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.calendar = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "calendar" => DispatchValue::Object(
            rt.wave2.date_ext.get(&id).map(|d| d.calendar).unwrap_or(0),
        ),
        "setLocale:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.locale = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "locale" => DispatchValue::Object(
            rt.wave2.date_ext.get(&id).map(|d| d.locale).unwrap_or(0),
        ),
        "setTimeZone:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.time_zone = carg::object(args, 0);
            }
            DispatchValue::Void
        }
        "timeZone" => DispatchValue::Object(
            rt.wave2.date_ext.get(&id).map(|d| d.time_zone).unwrap_or(0),
        ),
        "setPreferredDatePickerStyle:" => {
            if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
                de.preferred_style = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "preferredDatePickerStyle" => dv_int(
            rt.wave2.date_ext.get(&id).map(|d| d.preferred_style).unwrap_or(0),
        ),
        "setCompactStyle:" => DispatchValue::Void,
        "compactStyle" => dv_int(0),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}

fn stack_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let v = match selector {
        "initWithArrangedSubviews:" => {
            for handle in carg::objects(args, 0) {
                if let Some(s) = vid(rt, handle) {
                    add_subview(rt, id, s, view_subviews(rt, id).len());
                    if let Some(st) = rt.stacks.get_mut(&id) {
                        if !st.arranged_subviews.contains(&s) {
                            st.arranged_subviews.push(s);
                        }
                    }
                }
            }
            DispatchValue::Object(id.0 as u64)
        }
        "addArrangedSubview:" => {
            if let Some(s) = vid(rt, carg::object(args, 0)) {
                add_subview(rt, id, s, view_subviews(rt, id).len());
                if let Some(st) = rt.stacks.get_mut(&id) {
                    if !st.arranged_subviews.contains(&s) {
                        st.arranged_subviews.push(s);
                    }
                }
            }
            DispatchValue::Void
        }
        "removeArrangedSubview:" => {
            if let Some(s) = vid(rt, carg::object(args, 0)) {
                if let Some(st) = rt.stacks.get_mut(&id) {
                    st.arranged_subviews.retain(|x| *x != s);
                }
            }
            DispatchValue::Void
        }
        "insertArrangedSubview:atIndex:" => {
            if let Some(s) = vid(rt, carg::object(args, 0)) {
                let idx = carg::int(args, 1).max(0) as usize;
                add_subview(rt, id, s, idx.min(view_subviews(rt, id).len()));
                if let Some(st) = rt.stacks.get_mut(&id) {
                    st.arranged_subviews.retain(|x| *x != s);
                    let at = idx.min(st.arranged_subviews.len());
                    st.arranged_subviews.insert(at, s);
                }
            }
            DispatchValue::Void
        }
        "arrangedSubviews" => DispatchValue::Objects(
            rt.stacks
                .get(&id)
                .map(|s| s.arranged_subviews.iter().map(|v| v.0 as u64).collect())
                .unwrap_or_default(),
        ),
        "setAxis:" => {
            if let Some(st) = rt.stacks.get_mut(&id) {
                st.axis = if carg::int(args, 0) == 1 {
                    StackAxis::Vertical
                } else {
                    StackAxis::Horizontal
                };
            }
            DispatchValue::Void
        }
        "axis" => dv_int(match rt.stacks.get(&id).map(|s| s.axis) {
            Some(StackAxis::Vertical) => 1,
            _ => 0,
        }),
        "setDistribution:" => {
            if let Some(se) = rt.wave2.stack_ext.get_mut(&id) {
                se.distribution = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "distribution" => dv_int(rt.wave2.stack_ext.get(&id).map(|s| s.distribution).unwrap_or(0)),
        "setAlignment:" => {
            if let Some(se) = rt.wave2.stack_ext.get_mut(&id) {
                se.alignment = carg::int(args, 0);
            }
            DispatchValue::Void
        }
        "alignment" => dv_int(rt.wave2.stack_ext.get(&id).map(|s| s.alignment).unwrap_or(0)),
        "setSpacing:" => {
            if let Some(st) = rt.stacks.get_mut(&id) {
                st.spacing = carg::float(args, 0) as f32;
            }
            DispatchValue::Void
        }
        "spacing" => DispatchValue::Double(rt.stacks.get(&id).map(|s| f64::from(s.spacing)).unwrap_or(0.0)),
        "setCustomSpacing:afterView:" => {
            if let Some(view) = vid(rt, carg::object(args, 1)) {
                if let Some(se) = rt.wave2.stack_ext.get_mut(&id) {
                    se.custom_spacing.insert(view, carg::float(args, 0) as f32);
                }
            }
            DispatchValue::Void
        }
        "customSpacingAfterView:" => {
            let spacing = rt.stacks.get(&id).map(|s| s.spacing).unwrap_or(0.0);
            let custom = vid(rt, carg::object(args, 0))
                .and_then(|view| rt.wave2.stack_ext.get(&id).and_then(|se| se.custom_spacing.get(&view).copied()));
            DispatchValue::Double(f64::from(custom.unwrap_or(spacing)))
        }
        "setBaselineRelativeArrangement:" => {
            if let Some(se) = rt.wave2.stack_ext.get_mut(&id) {
                se.baseline_relative = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isBaselineRelativeArrangement" => dv_int(
            rt.wave2.stack_ext.get(&id).map(|s| i64::from(s.baseline_relative)).unwrap_or(0),
        ),
        "setLayoutMarginsRelativeArrangement:" => {
            if let Some(se) = rt.wave2.stack_ext.get_mut(&id) {
                se.margins_relative = carg::bool(args, 0);
            }
            DispatchValue::Void
        }
        "isLayoutMarginsRelativeArrangement" => dv_int(
            rt.wave2.stack_ext.get(&id).map(|s| i64::from(s.margins_relative)).unwrap_or(0),
        ),
        _ => return Err(UIKitError::UnsupportedDispatch { selector: selector.to_string() }),
    };
    Ok(v)
}

pub fn dispatch_class(
    rt: &mut UIKitRuntime,
    class: &str,
    selector: &str,
    args: &[DispatchArg],
) -> Option<Result<DispatchValue, UIKitError>> {
    let result = match (class, selector) {
        ("UIButton", "buttonWithType:") => {
            let id = new_view(rt, "UIButton");
            rt.setup_view_state(id, "UIButton");
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.button_type = carg::int(args, 0);
            }
            Ok(DispatchValue::Object(id.0 as u64))
        }
        ("UIButton", "buttonWithType:primaryAction:") => {
            let id = new_view(rt, "UIButton");
            rt.setup_view_state(id, "UIButton");
            if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
                be.button_type = carg::int(args, 0);
            }
            let a = carg::object(args, 1);
            if a != 0 {
                if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
                    ce.actions.push((a, 1 << 6));
                }
            }
            Ok(DispatchValue::Object(id.0 as u64))
        }
        ("UICollectionViewLayoutAttributes", "layoutAttributesForCellWithIndexPath:") => {
            let (s, i) = carg::index_path(args, 0);
            Ok(DispatchValue::Object(make_layout_attrs(rt, "", s, i, CGRect::new(0.0, 0.0, 50.0, 50.0))))
        }
        ("UICollectionViewLayoutAttributes", "layoutAttributesForSupplementaryViewOfKind:withIndexPath:") => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            Ok(DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, CGRect::new(0.0, 0.0, 50.0, 50.0))))
        }
        ("UICollectionViewLayoutAttributes", "layoutAttributesForDecorationViewOfKind:withIndexPath:") => {
            let kind = carg::text(args, 0);
            let (s, i) = carg::index_path(args, 1);
            Ok(DispatchValue::Object(make_layout_attrs(rt, &kind, s, i, CGRect::new(0.0, 0.0, 50.0, 50.0))))
        }
        _ => return None,
    };
    Some(result)
}

pub fn dispatch_value(
    rt: &mut UIKitRuntime,
    _class: &str,
    selector: &str,
    object: u64,
    args: &[DispatchArg],
) -> Option<Result<DispatchValue, UIKitError>> {
    if rt.wave2.layout_attrs.contains_key(&object) {
        return Some(layout_attrs_dispatch(rt, object, selector, args));
    }
    if rt.wave2.invalidation_contexts.contains_key(&object) {
        return Some(invalidation_dispatch(rt, object, selector, args));
    }
    if rt.wave2.layouts.contains_key(&object) {
        return Some(layout_object_dispatch(rt, object, selector, args));
    }
    if rt.wave2.text_ranges.contains_key(&object) {
        let (s, l) = rt.wave2.text_ranges.get(&object).copied().unwrap_or((0, 0));
        return Some(match selector {
            "isEmpty" => Ok(dv_int(i64::from(l == 0))),
            "start" => Ok(DispatchValue::Object(make_text_position(rt, s))),
            "end" => Ok(DispatchValue::Object(make_text_position(rt, s + l))),
            _ => Err(arg::err(selector)),
        });
    }
    let id = vid(rt, object)?;
    let class = view_class(rt, id);
    ensure_state(rt, id, &class);
    sync_ext_from_lib(rt, id);
    // Input-trait selectors share the field/view implementation.
    match selector {
        "setKeyboardType:" | "keyboardType" | "setKeyboardAppearance:" | "keyboardAppearance"
        | "setReturnKeyType:" | "returnKeyType" | "setAutocapitalizationType:"
        | "autocapitalizationType" | "setAutocorrectionType:" | "autocorrectionType"
        | "setSpellCheckingType:" | "spellCheckingType" | "setSecureTextEntry:"
        | "isSecureTextEntry" | "setTextContentType:" | "textContentType"
        | "setEnablesReturnKeyAutomatically:" | "enablesReturnKeyAutomatically"
        | "setInputView:" | "inputView" | "setInputAccessoryView:" | "inputAccessoryView" => {
            if let Ok(v) = input_traits_dispatch(rt, id, selector, args) {
                return Some(Ok(v));
            }
            return None;
        }
        _ => {}
    }
    if rt.class_inherits(&class, "UITableView") {
        if let Ok(v) = table_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UICollectionView") {
        if let Ok(v) = collection_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UITableViewCell")
        || rt.class_inherits(&class, "UICollectionReusableView")
    {
        if let Ok(v) = cell_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UITextField") {
        if let Ok(v) = text_field_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UITextView") {
        if let Ok(v) = text_view_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UISearchBar") {
        if let Ok(v) = search_bar_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIButton") {
        if let Ok(v) = button_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIRefreshControl") {
        if let Ok(v) = refresh_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIActivityIndicatorView")
        || rt.class_inherits(&class, "UIProgressView")
        || rt.class_inherits(&class, "UIPageControl")
        || rt.class_inherits(&class, "UISegmentedControl")
        || rt.class_inherits(&class, "UISlider")
        || rt.class_inherits(&class, "UISwitch")
        || rt.class_inherits(&class, "UIStepper")
    {
        if let Ok(v) = small_control_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIPickerView") {
        if let Ok(v) = picker_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIDatePicker") {
        if let Ok(v) = date_picker_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIStackView") {
        if let Ok(v) = stack_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIScrollView") {
        if let Ok(v) = scroll_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    if rt.class_inherits(&class, "UIControl") {
        if let Ok(v) = control_dispatch(rt, id, selector, args) {
            return Some(Ok(v));
        }
    }
    None
}

/// Views allocated through the pre-Wave-2 `alloc_object` arms
/// carry only their lib model; create the Wave 2 state on
/// first use.
/// Copy lib-model fields into Wave 2 ext state. Lib models
/// are kept in sync by every Wave 2 setter, and host code
/// (lib helpers, tests) mutates lib models directly; this
/// keeps ext authoritative-but-current for dispatch.
pub fn sync_ext_from_lib(rt: &mut UIKitRuntime, id: ViewId) {
    if let Some(lib) = rt.buttons.get(&id).cloned() {
        if let Some(ce) = rt.wave2.control_ext.get_mut(&id) {
            ce.enabled = lib.enabled;
        }
        if let Some(be) = rt.wave2.button_ext.get_mut(&id) {
            if !be.titles.contains_key(&0) && !lib.title.is_empty() {
                be.titles.insert(0, lib.title.clone());
                be.title = lib.title.clone();
            }
        }
    }
    if let Some(lib) = rt.switches.get(&id).cloned() {
        if let Some(se) = rt.wave2.switch_ext.get_mut(&id) {
            se.on = lib.on;
        }
    }
    if let Some(lib) = rt.sliders.get(&id).cloned() {
        if let Some(se) = rt.wave2.slider_ext.get_mut(&id) {
            se.value = lib.value;
            se.min = lib.minimum_value;
            se.max = lib.maximum_value;
            se.continuous = lib.continuous;
        }
    }
    if let Some(lib) = rt.steppers.get(&id).cloned() {
        if let Some(se) = rt.wave2.stepper_ext.get_mut(&id) {
            se.value = lib.value;
            se.min = lib.minimum_value;
            se.max = lib.maximum_value;
            se.step = lib.step_value;
            se.wraps = lib.wraps;
        }
    }
    if let Some(lib) = rt.segmented_controls.get(&id).cloned() {
        if let Some(se) = rt.wave2.segmented_ext.get_mut(&id) {
            se.selected = lib.selected_segment_index as i64;
            if se.segments.is_empty() && !lib.segments.is_empty() {
                se.segments = lib
                    .segments
                    .iter()
                    .map(|title| Segment {
                        title: Some(title.clone()),
                        image: None,
                        width: 0.0,
                        enabled: true,
                        content_offset: (0.0, 0.0),
                    })
                    .collect();
            }
        }
    }
    if let Some(lib) = rt.page_controls.get(&id).cloned() {
        if let Some(pe) = rt.wave2.page_ext.get_mut(&id) {
            pe.number_of_pages = lib.number_of_pages as i64;
            pe.current_page = lib.current_page as i64;
            pe.hides_for_single = lib.hides_for_single_page;
        }
    }
    if let Some(lib) = rt.progress_views.get(&id).cloned() {
        if let Some(pe) = rt.wave2.progress_ext.get_mut(&id) {
            pe.progress = lib.progress;
        }
    }
    if let Some(lib) = rt.activity_indicators.get(&id).cloned() {
        if let Some(ie) = rt.wave2.indicator_ext.get_mut(&id) {
            ie.animating = lib.animating;
            ie.hides_when_stopped = lib.hides_when_stopped;
        }
    }
    if let Some(lib) = rt.pickers.get(&id).cloned() {
        if !lib.components.is_empty() {
            if let Some(pe) = rt.wave2.picker_ext.get_mut(&id) {
                pe.component_counts = lib.components.iter().map(|c| c.len()).collect();
                pe.titles = lib.components.clone();
                pe.selected = lib.selected_rows.iter().map(|r| *r as i64).collect();
            }
        }
    }
    if let Some(lib) = rt.date_pickers.get(&id).cloned() {
        if let Some(de) = rt.wave2.date_ext.get_mut(&id) {
            de.date = lib.date;
            de.mode = match lib.mode {
                UIDatePickerMode::Time => 0,
                UIDatePickerMode::Date => 1,
                UIDatePickerMode::DateAndTime => 2,
                UIDatePickerMode::CountDownTimer => 3,
            };
            de.minimum = lib.minimum_date;
            de.maximum = lib.maximum_date;
        }
    }
    if let Some(lib) = rt.text_fields.get(&id).cloned() {
        if let Some(fe) = rt.wave2.text_field_ext.get_mut(&id) {
            fe.text = lib.text.clone();
            fe.placeholder = lib.placeholder.clone();
        }
    }
    if let Some(lib) = rt.text_views.get(&id).cloned() {
        if let Some(te) = rt.wave2.text_view_ext.get_mut(&id) {
            te.text = lib.text.clone();
            te.editable = lib.editable;
            te.selected_range = lib.selected_range;
        }
    }
    if let Some(lib) = rt.search_bars.get(&id).cloned() {
        let field = rt.wave2.search_bar_ext.get(&id).map(|sb| sb.text_field);
        if let Some(se) = rt.wave2.search_bar_ext.get_mut(&id) {
            se.scope_titles = lib.scope_titles.clone();
            se.selected_scope = lib.selected_scope as i64;
        }
        if let Some(field) = field {
            if let Some(fe) = rt.wave2.text_field_ext.get_mut(&field) {
                fe.text = lib.text.clone();
                fe.placeholder = lib.placeholder.clone();
            }
        }
    }
    if let Some(lib) = rt.tables.get(&id).cloned() {
        if let Some(te) = rt.wave2.table_ext.get_mut(&id) {
            if te.counts.is_empty() && !lib.sections.is_empty() {
                te.counts = lib.sections.iter().map(|s| s.len()).collect();
            }
        }
    }
    if let Some(lib) = rt.collections.get(&id).cloned() {
        if let Some(ce) = rt.wave2.collection_ext.get_mut(&id) {
            if ce.counts.is_empty() && !lib.sections.is_empty() {
                ce.counts = lib.sections.iter().map(|s| s.len()).collect();
            }
        }
    }
}

fn ensure_state(rt: &mut UIKitRuntime, id: ViewId, class: &str) {
    let missing = (rt.class_inherits(class, "UIControl")
        && !rt.wave2.control_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIButton") && !rt.wave2.button_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIScrollView") && !rt.wave2.scroll_ext.contains_key(&id))
        || (rt.class_inherits(class, "UITableView") && !rt.wave2.table_ext.contains_key(&id))
        || (rt.class_inherits(class, "UICollectionView")
            && !rt.wave2.collection_ext.contains_key(&id))
        || ((rt.class_inherits(class, "UITableViewCell")
            || rt.class_inherits(class, "UICollectionReusableView"))
            && !rt.wave2.cell_ext.contains_key(&id))
        || (rt.class_inherits(class, "UITextField") && !rt.wave2.text_field_ext.contains_key(&id))
        || (rt.class_inherits(class, "UITextView") && !rt.wave2.text_view_ext.contains_key(&id))
        || (rt.class_inherits(class, "UISearchBar") && !rt.wave2.search_bar_ext.contains_key(&id))
        || (rt.class_inherits(class, "UISwitch") && !rt.wave2.switch_ext.contains_key(&id))
        || (rt.class_inherits(class, "UISlider") && !rt.wave2.slider_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIStepper") && !rt.wave2.stepper_ext.contains_key(&id))
        || (rt.class_inherits(class, "UISegmentedControl")
            && !rt.wave2.segmented_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIPageControl") && !rt.wave2.page_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIProgressView") && !rt.wave2.progress_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIActivityIndicatorView")
            && !rt.wave2.indicator_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIPickerView") && !rt.wave2.picker_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIDatePicker") && !rt.wave2.date_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIRefreshControl") && !rt.wave2.refresh_ext.contains_key(&id))
        || (rt.class_inherits(class, "UIStackView") && !rt.stacks.contains_key(&id));
    if missing {
        rt.setup_view_state(id, class);
    }
}

fn input_traits_dispatch(
    rt: &mut UIKitRuntime,
    id: ViewId,
    selector: &str,
    args: &[DispatchArg],
) -> Result<DispatchValue, UIKitError> {
    let is_field = rt.wave2.text_field_ext.contains_key(&id);
    let is_view = rt.wave2.text_view_ext.contains_key(&id);
    let is_search = rt.wave2.search_bar_ext.contains_key(&id);
    if !is_field && !is_view && !is_search {
        return Err(arg::err(selector));
    }
    macro_rules! get_int {
        ($field:ident) => {
            if is_field {
                rt.wave2.text_field_ext.get(&id).map(|f| f.$field).unwrap_or(0)
            } else if is_view {
                rt.wave2.text_view_ext.get(&id).map(|f| f.$field).unwrap_or(0)
            } else {
                rt.wave2.search_bar_ext.get(&id).map(|f| f.$field).unwrap_or(0)
            }
        };
    }
    macro_rules! set_int {
        ($field:ident, $v:expr) => {
            if is_field {
                if let Some(f) = rt.wave2.text_field_ext.get_mut(&id) {
                    f.$field = $v;
                }
            } else if is_view {
                if let Some(f) = rt.wave2.text_view_ext.get_mut(&id) {
                    f.$field = $v;
                }
            } else if let Some(f) = rt.wave2.search_bar_ext.get_mut(&id) {
                f.$field = $v;
            }
        };
    }
    macro_rules! get_bool {
        ($field:ident) => {
            if is_field {
                rt.wave2.text_field_ext.get(&id).map(|f| f.$field).unwrap_or(false)
            } else if is_view {
                rt.wave2.text_view_ext.get(&id).map(|f| f.$field).unwrap_or(false)
            } else {
                rt.wave2.search_bar_ext.get(&id).map(|f| f.$field).unwrap_or(false)
            }
        };
    }
    macro_rules! set_bool {
        ($field:ident, $v:expr) => {
            if is_field {
                if let Some(f) = rt.wave2.text_field_ext.get_mut(&id) {
                    f.$field = $v;
                }
            } else if is_view {
                if let Some(f) = rt.wave2.text_view_ext.get_mut(&id) {
                    f.$field = $v;
                }
            } else if let Some(f) = rt.wave2.search_bar_ext.get_mut(&id) {
                f.$field = $v;
            }
        };
    }
    let v = match selector {
        "setKeyboardType:" => {
            set_int!(keyboard_type, carg::int(args, 0));
            DispatchValue::Void
        }
        "keyboardType" => dv_int(get_int!(keyboard_type)),
        "setKeyboardAppearance:" => {
            set_int!(keyboard_appearance, carg::int(args, 0));
            DispatchValue::Void
        }
        "keyboardAppearance" => dv_int(get_int!(keyboard_appearance)),
        "setReturnKeyType:" => {
            set_int!(return_key_type, carg::int(args, 0));
            DispatchValue::Void
        }
        "returnKeyType" => dv_int(get_int!(return_key_type)),
        "setAutocapitalizationType:" => {
            set_int!(autocapitalization, carg::int(args, 0));
            DispatchValue::Void
        }
        "autocapitalizationType" => dv_int(get_int!(autocapitalization)),
        "setAutocorrectionType:" => {
            set_int!(autocorrection, carg::int(args, 0));
            DispatchValue::Void
        }
        "autocorrectionType" => dv_int(get_int!(autocorrection)),
        "setSpellCheckingType:" => {
            set_int!(spell_checking, carg::int(args, 0));
            DispatchValue::Void
        }
        "spellCheckingType" => dv_int(get_int!(spell_checking)),
        "setSecureTextEntry:" => {
            set_bool!(secure_entry, carg::bool(args, 0));
            DispatchValue::Void
        }
        "isSecureTextEntry" => dv_int(i64::from(get_bool!(secure_entry))),
        "setTextContentType:" => {
            let t = carg::text(args, 0);
            if is_field {
                if let Some(f) = rt.wave2.text_field_ext.get_mut(&id) {
                    f.text_content_type = t;
                }
            } else if is_view {
                if let Some(f) = rt.wave2.text_view_ext.get_mut(&id) {
                    f.text_content_type = t;
                }
            }
            DispatchValue::Void
        }
        "textContentType" => {
            let t = if is_field {
                rt.wave2.text_field_ext.get(&id).map(|f| f.text_content_type.clone()).unwrap_or_default()
            } else if is_view {
                rt.wave2.text_view_ext.get(&id).map(|f| f.text_content_type.clone()).unwrap_or_default()
            } else {
                String::new()
            };
            if t.is_empty() {
                DispatchValue::Object(0)
            } else {
                DispatchValue::Text(t)
            }
        }
        "setEnablesReturnKeyAutomatically:" => {
            set_bool!(enables_return_key, carg::bool(args, 0));
            DispatchValue::Void
        }
        "enablesReturnKeyAutomatically" => dv_int(i64::from(get_bool!(enables_return_key))),
        "setInputView:" => {
            let view = carg::object(args, 0);
            if is_field {
                if let Some(f) = rt.wave2.text_field_ext.get_mut(&id) {
                    f.input_view = ObjRef::handle(view);
                }
            } else if is_view {
                if let Some(f) = rt.wave2.text_view_ext.get_mut(&id) {
                    f.input_view = ObjRef::handle(view);
                }
            }
            DispatchValue::Void
        }
        "inputView" => DispatchValue::Object(if is_field {
            rt.wave2.text_field_ext.get(&id).map(|f| f.input_view.id).unwrap_or(0)
        } else if is_view {
            rt.wave2.text_view_ext.get(&id).map(|f| f.input_view.id).unwrap_or(0)
        } else {
            0
        }),
        "setInputAccessoryView:" => {
            let view = carg::object(args, 0);
            if is_field {
                if let Some(f) = rt.wave2.text_field_ext.get_mut(&id) {
                    f.input_accessory_view = ObjRef::handle(view);
                }
            } else if is_view {
                if let Some(f) = rt.wave2.text_view_ext.get_mut(&id) {
                    f.input_accessory_view = ObjRef::handle(view);
                }
            }
            DispatchValue::Void
        }
        "inputAccessoryView" => DispatchValue::Object(if is_field {
            rt.wave2.text_field_ext.get(&id).map(|f| f.input_accessory_view.id).unwrap_or(0)
        } else if is_view {
            rt.wave2.text_view_ext.get(&id).map(|f| f.input_accessory_view.id).unwrap_or(0)
        } else {
            0
        }),
        _ => return Err(arg::err(selector)),
    };
    Ok(v)
}
