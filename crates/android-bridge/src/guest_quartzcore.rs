//! Host presentation bridge for the guest QuartzCore
//! dylib (tools/guest-dylib/src/GuestQuartzCore.m).
//!
//! The guest dylib owns layer state: geometry, paint,
//! sublayer order, and animations live in guest CALayer
//! objects. Every mutation calls one of the IOSGuestLayer*
//! C functions below, which applies the same change to the
//! host CALayer in the mirror tree (a view's layer, or a
//! standalone layer in the detached pool). Host rendering
//! then reflects corner-radius clipping, borders,
//! gradients, shapes, text, opacity, and sublayer order.
//!
//! Indices sit after the libSystem bridge table (which
//! ends at 989 once renumbered past the guest UIKit
//! table); dispatch checks this range before libSystem.

use std::cell::RefCell;
use std::rc::Rc;

use objc_runtime::bridge::BridgeError;
use objc_runtime::direct::{BridgeCore, DirectGate};

use crate::guest_uikit::{cstr, double_at, guest_addr_array, image_handle};
use crate::hle_dispatch::{guest_call_full, guest_view_handle, HleState};

pub mod layer_fn {
    pub const CREATED: u32 = 990;
    pub const BIND_VIEW: u32 = 991;
    pub const SET_FRAME: u32 = 992;
    pub const SET_BOUNDS: u32 = 993;
    pub const SET_POSITION_ANCHOR: u32 = 994;
    pub const SET_OPACITY: u32 = 995;
    pub const SET_HIDDEN: u32 = 996;
    pub const SET_BACKGROUND: u32 = 997;
    pub const SET_CORNER: u32 = 998;
    pub const SET_BORDER: u32 = 999;
    pub const SET_SHADOW: u32 = 1000;
    pub const SET_CONTENTS: u32 = 1001;
    pub const ADD: u32 = 1002;
    pub const REMOVE: u32 = 1003;
    pub const SET_TRANSFORM: u32 = 1004;
    pub const SET_GRADIENT: u32 = 1005;
    pub const SET_SHAPE: u32 = 1006;
    pub const SET_SHAPE_PROPS: u32 = 1007;
    pub const SET_TEXT: u32 = 1008;
    pub const SET_NAME: u32 = 1009;
    pub const SET_ZPOSITION: u32 = 1010;
    pub const SET_CONTENTS_GEOMETRY: u32 = 1011;
    pub const SET_PROPS: u32 = 1012;
    pub const SET_MASK: u32 = 1013;
    pub const SET_SHADOW_PATH: u32 = 1014;
    pub const BEGIN_IMAGE: u32 = 1015;
    pub const END_IMAGE: u32 = 1016;
    pub const MEDIA_TIME: u32 = 1017;
    pub const DISPLAY_LINK_SET: u32 = 1018;
    pub const SET_FILTERS: u32 = 1019;
    pub const FIRST: u32 = CREATED;
    pub const LAST: u32 = SET_FILTERS;
}

/// Symbol name to bridge index, consulted by
/// c_fn_for_symbol.
pub fn layer_fn_for_symbol(symbol: &str) -> Option<u32> {
    Some(match symbol {
        "_IOSGuestLayerCreated" => layer_fn::CREATED,
        "_IOSGuestLayerBindView" => layer_fn::BIND_VIEW,
        "_IOSGuestLayerSetFrame" => layer_fn::SET_FRAME,
        "_IOSGuestLayerSetBounds" => layer_fn::SET_BOUNDS,
        "_IOSGuestLayerSetPositionAnchor" => layer_fn::SET_POSITION_ANCHOR,
        "_IOSGuestLayerSetOpacity" => layer_fn::SET_OPACITY,
        "_IOSGuestLayerSetHidden" => layer_fn::SET_HIDDEN,
        "_IOSGuestLayerSetBackground" => layer_fn::SET_BACKGROUND,
        "_IOSGuestLayerSetCorner" => layer_fn::SET_CORNER,
        "_IOSGuestLayerSetBorder" => layer_fn::SET_BORDER,
        "_IOSGuestLayerSetShadow" => layer_fn::SET_SHADOW,
        "_IOSGuestLayerSetContents" => layer_fn::SET_CONTENTS,
        "_IOSGuestLayerAdd" => layer_fn::ADD,
        "_IOSGuestLayerRemove" => layer_fn::REMOVE,
        "_IOSGuestLayerSetTransform" => layer_fn::SET_TRANSFORM,
        "_IOSGuestLayerSetGradient" => layer_fn::SET_GRADIENT,
        "_IOSGuestLayerSetShape" => layer_fn::SET_SHAPE,
        "_IOSGuestLayerSetShapeProps" => layer_fn::SET_SHAPE_PROPS,
        "_IOSGuestLayerSetText" => layer_fn::SET_TEXT,
        "_IOSGuestLayerSetName" => layer_fn::SET_NAME,
        "_IOSGuestLayerSetZPosition" => layer_fn::SET_ZPOSITION,
        "_IOSGuestLayerSetContentsGeometry" => layer_fn::SET_CONTENTS_GEOMETRY,
        "_IOSGuestLayerSetProps" => layer_fn::SET_PROPS,
        "_IOSGuestLayerSetMask" => layer_fn::SET_MASK,
        "_IOSGuestLayerSetShadowPath" => layer_fn::SET_SHADOW_PATH,
        "_IOSGuestLayerBeginImage" => layer_fn::BEGIN_IMAGE,
        "_IOSGuestLayerEndImage" => layer_fn::END_IMAGE,
        "_IOSGuestMediaTime" => layer_fn::MEDIA_TIME,
        "_IOSGuestDisplayLinkSet" => layer_fn::DISPLAY_LINK_SET,
        "_IOSGuestLayerSetFilters" => layer_fn::SET_FILTERS,
        _ => return None,
    })
}

/// Layer kinds the guest dylib reports at creation.
fn kind_name(kind: u64) -> &'static str {
    match kind {
        1 => "CAGradientLayer",
        2 => "CAShapeLayer",
        3 => "CATextLayer",
        4 => "CATransformLayer",
        5 => "CAScrollLayer",
        6 => "CATiledLayer",
        7 => "CAReplicatorLayer",
        8 => "CAEmitterLayer",
        9 => "CAMetalLayer",
        _ => "CALayer",
    }
}

fn color_at(gate: &DirectGate, base: usize) -> coregraphics::CGColor {
    coregraphics::CGColor::new(
        double_at(gate, base) as f32,
        double_at(gate, base + 1) as f32,
        double_at(gate, base + 2) as f32,
        double_at(gate, base + 3) as f32,
    )
}

fn rect_at(gate: &DirectGate, base: usize) -> coregraphics::CGRect {
    coregraphics::CGRect::new(
        double_at(gate, base) as f32,
        double_at(gate, base + 1) as f32,
        double_at(gate, base + 2) as f32,
        double_at(gate, base + 3) as f32,
    )
}

/// The host layer id for a guest layer address, creating
/// the standalone host layer on first sight (a layer the
/// dylib initialized before this bridge ran).
fn layer_id(state: &mut HleState, addr: u64) -> Option<u32> {
    if addr == 0 {
        return None;
    }
    if let Some(id) = state.guest_layers.get(&addr) {
        return Some(*id);
    }
    let id = state.uikit.alloc_guest_layer("CALayer");
    state.guest_layers.insert(addr, id);
    Some(id)
}

/// Pair one SwiftUI-style view rebuild against the host
/// layer tree and run phase one of the two-phase apply:
/// paired animations are armed and the old values are
/// committed into the tree, so the next rendered frame shows
/// the old state and interpolation then runs toward the new
/// values. Pairing keys are `role@<structural index path>`
/// (see `coreanimation::animation_identity`); duplicate
/// identities skip only their own pairing. The caller ticks
/// the returned engine per frame and re-applies it.
pub fn pair_view_rebuild(
    old: &coreanimation::ViewNode,
    new: &coreanimation::ViewNode,
    root: &mut coreanimation::CALayer,
) -> (coreanimation::AnimationEngine, coreanimation::PairingResult) {
    let pairing = coreanimation::pair_rebuild(old, new);
    let engine = coreanimation::AnimationEngine::begin(pairing.clone());
    engine.apply_to_layer_tree(root);
    (engine, pairing)
}

/// Mutable host layer for a guest layer address.
fn host_layer<'a>(state: &'a mut HleState, addr: u64) -> Option<&'a mut coreanimation::CALayer> {
    let id = layer_id(state, addr)?;
    let root = state.uikit.guest_layer_root_of(id)?;
    state.uikit.guest_layer_mut(root, id)
}

fn read_doubles(core: &BridgeCore, addr: u64, count: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let bits = core.read_u64(addr + (index as u64) * 8).unwrap_or(0);
        out.push(f64::from_bits(bits));
    }
    out
}

fn gravity_name(gravity: u64) -> &'static str {
    match gravity {
        1 => "resizeAspect",
        2 => "resizeAspectFill",
        3 => "center",
        4 => "top",
        5 => "bottom",
        6 => "left",
        7 => "right",
        8 => "topLeft",
        9 => "topRight",
        10 => "bottomLeft",
        11 => "bottomRight",
        12 => "redraw",
        _ => "resize",
    }
}

pub fn call_layer_fn(
    cell: &Rc<RefCell<HleState>>,
    core: &mut BridgeCore,
    index: u32,
    gate: &mut DirectGate,
) -> Result<(), BridgeError> {
    let x = gate.x;
    gate.x[0] = 0;
    match index {
        layer_fn::MEDIA_TIME => {
            let state = cell.borrow();
            gate.v[0] = state.media_epoch.elapsed().as_secs_f64().to_bits() as u128;
            return Ok(());
        }
        layer_fn::DISPLAY_LINK_SET => {
            let mut state = cell.borrow_mut();
            if x[2] != 0 {
                state.display_links.insert(x[0], x[1] != 0);
            } else {
                state.display_links.remove(&x[0]);
            }
            return Ok(());
        }
        layer_fn::BEGIN_IMAGE => {
            let width = double_at(gate, 0);
            let height = double_at(gate, 1);
            let scale = double_at(gate, 2);
            let scale = if scale > 0.0 { scale } else { 1.0 };
            let px_w = (width * scale).round().clamp(1.0, 8192.0) as usize;
            let px_h = (height * scale).round().clamp(1.0, 8192.0) as usize;
            let mut state = cell.borrow_mut();
            match coregraphics::CGContext::new(px_w, px_h) {
                Ok(mut context) => {
                    context.scale_ctm(scale as f32, scale as f32);
                    state.uikit.wave2.graphics_stack.push(context);
                    gate.x[0] = 1;
                }
                Err(_) => gate.x[0] = 0,
            }
            return Ok(());
        }
        layer_fn::END_IMAGE => {
            let mut state = cell.borrow_mut();
            let Some(context) = state.uikit.wave2.graphics_stack.pop() else {
                return Ok(());
            };
            let image = coregraphics::CGImage::from_context(&context);
            let png = image.to_png_bytes();
            let scale = double_at(gate, 0);
            let handle = state
                .uikit
                .image_from_data(&png, if scale > 0.0 { scale as f32 } else { 1.0 })
                .unwrap_or(0);
            gate.x[0] = handle;
            return Ok(());
        }
        _ => {}
    }
    let mut state = cell.borrow_mut();
    match index {
        layer_fn::CREATED => {
            let id = state.uikit.alloc_guest_layer(kind_name(x[1]));
            match x[1] {
                1 => {
                    if let Some(layer) = state.uikit.guest_layer_mut(None, id) {
                        layer.gradient = Some(coreanimation::CAGradientLayer::new(Vec::new()));
                    }
                }
                2 => {
                    if let Some(layer) = state.uikit.guest_layer_mut(None, id) {
                        layer.shape = Some(coreanimation::LayerShape::default());
                    }
                }
                3 => {
                    if let Some(layer) = state.uikit.guest_layer_mut(None, id) {
                        layer.text = Some(coreanimation::LayerText::default());
                    }
                }
                _ => {}
            }
            state.guest_layers.insert(x[0], id);
        }
        layer_fn::BIND_VIEW => {
            // The guest layer becomes the view's layer: the
            // host layer id is the view id. A standalone
            // host layer created at init is discarded; the
            // guest syncs its properties after binding.
            let handle = guest_view_handle(&mut state, core, x[1]);
            if handle != 0 {
                if let Some(old) = state.guest_layers.remove(&x[0]) {
                    if old >= 1_000_000 {
                        state.uikit.wave2.detached_layers.remove(&old);
                    }
                }
                state.guest_layers.insert(x[0], handle as u32);
                let root = uikit::ViewId(handle as u32);
                if let Some(layer) = state.uikit.guest_layer_mut(Some(root), handle as u32) {
                    match x[2] {
                        1 => {
                            layer.gradient =
                                Some(coreanimation::CAGradientLayer::new(Vec::new()))
                        }
                        2 => layer.shape = Some(coreanimation::LayerShape::default()),
                        3 => layer.text = Some(coreanimation::LayerText::default()),
                        _ => {}
                    }
                }
            }
        }
        layer_fn::SET_FRAME => {
            let frame = rect_at(gate, 0);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.set_frame_geometry(frame);
            }
        }
        layer_fn::SET_BOUNDS => {
            let bounds = rect_at(gate, 0);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.set_bounds(bounds);
            }
        }
        layer_fn::SET_POSITION_ANCHOR => {
            let position =
                coregraphics::CGPoint::new(double_at(gate, 0) as f32, double_at(gate, 1) as f32);
            let anchor =
                coregraphics::CGPoint::new(double_at(gate, 2) as f32, double_at(gate, 3) as f32);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.set_position_anchor(position, anchor);
            }
        }
        layer_fn::SET_OPACITY => {
            let opacity = double_at(gate, 0) as f32;
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.opacity = opacity.clamp(0.0, 1.0);
            }
        }
        layer_fn::SET_HIDDEN => {
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.hidden = x[1] != 0;
            }
        }
        layer_fn::SET_BACKGROUND => {
            let color = if x[1] != 0 { Some(color_at(gate, 0)) } else { None };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.background_color = color;
            }
        }
        layer_fn::SET_CORNER => {
            let radius = double_at(gate, 0) as f32;
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.corner_radius = radius.max(0.0);
                layer.masks_to_bounds = x[1] != 0;
                layer.masked_corners = (x[2] as u32) & 0xF;
            }
        }
        layer_fn::SET_BORDER => {
            let width = double_at(gate, 0) as f32;
            let color = if x[1] != 0 { Some(color_at(gate, 1)) } else { None };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.set_border(width, color);
            }
        }
        layer_fn::SET_SHADOW => {
            let color = if x[1] != 0 { Some(color_at(gate, 0)) } else { None };
            let opacity = double_at(gate, 4) as f32;
            let offset = coregraphics::CGSize::new(
                double_at(gate, 5) as f32,
                double_at(gate, 6) as f32,
            );
            let radius = double_at(gate, 7) as f32;
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.set_shadow(opacity, radius, offset, color);
            }
        }
        layer_fn::SET_CONTENTS => {
            let name = cstr(core, x[2]);
            let handle = image_handle(
                &mut state,
                x[1],
                &name,
                double_at(gate, 0),
                double_at(gate, 1),
                x[3] as i64,
                x[4],
            );
            let contents = if handle != 0 {
                state
                    .uikit
                    .wave2
                    .images
                    .get(&handle)
                    .map(|image| image.image.clone())
            } else {
                None
            };
            let scale = double_at(gate, 2) as f32;
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.contents = contents;
                layer.contents_gravity = gravity_name(x[5]).to_string();
                if scale > 0.0 {
                    layer.contents_scale = scale;
                }
            }
        }
        layer_fn::ADD => {
            let parent_id = layer_id(&mut state, x[0]);
            let child_id = layer_id(&mut state, x[1]);
            if let (Some(parent_id), Some(child_id)) = (parent_id, child_id) {
                if parent_id != child_id {
                    match state.uikit.guest_layer_root_of(parent_id) {
                        Some(Some(root)) => {
                            // Pull the child out of a different
                            // tree first.
                            if let Some(Some(old_root)) =
                                state.uikit.guest_layer_root_of(child_id)
                            {
                                if old_root != root {
                                    state.uikit.guest_layer_detach(Some(old_root), child_id);
                                }
                            }
                            state
                                .uikit
                                .guest_layer_attach(root, parent_id, child_id, x[2] as i64);
                        }
                        Some(None) => {
                            state.uikit.guest_layer_attach_detached(
                                parent_id,
                                child_id,
                                x[2] as i64,
                            );
                        }
                        None => {}
                    }
                }
            }
        }
        layer_fn::REMOVE => {
            if let Some(id) = layer_id(&mut state, x[0]) {
                if id < 1_000_000 {
                    // A view's own layer never detaches.
                } else if let Some(root) = state.uikit.guest_layer_root_of(id) {
                    state.uikit.guest_layer_detach(root, id);
                }
            }
        }
        layer_fn::SET_TRANSFORM => {
            let values = read_doubles(core, x[1], 16);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                for (slot, value) in layer.transform.iter_mut().zip(values.iter()) {
                    *slot = *value as f32;
                }
            }
        }
        layer_fn::SET_GRADIENT => {
            let count = (x[2] as usize).min(64);
            let raw = read_doubles(core, x[1], count * 4);
            let colors: Vec<coregraphics::CGColor> = raw
                .chunks_exact(4)
                .map(|c| {
                    coregraphics::CGColor::new(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32)
                })
                .collect();
            let locations = if x[3] != 0 {
                read_doubles(core, x[3], count)
                    .iter()
                    .map(|v| *v as f32)
                    .collect()
            } else {
                Vec::new()
            };
            let gradient_type = match x[4] {
                1 => coreanimation::GradientType::Radial,
                2 => coreanimation::GradientType::Conic,
                _ => coreanimation::GradientType::Axial,
            };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.gradient = Some(coreanimation::CAGradientLayer {
                    colors,
                    locations,
                    start_point: (double_at(gate, 0) as f32, double_at(gate, 1) as f32),
                    end_point: (double_at(gate, 2) as f32, double_at(gate, 3) as f32),
                    gradient_type,
                });
            }
        }
        layer_fn::SET_SHAPE => {
            let path = if x[1] != 0 {
                state
                    .uikit
                    .wave2
                    .paths
                    .get(&x[1])
                    .map(|entry| entry.path.clone())
            } else {
                None
            };
            let fill = if x[2] != 0 { Some(color_at(gate, 0)) } else { None };
            let stroke = if x[3] != 0 { Some(color_at(gate, 4)) } else { None };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                let shape = layer.shape.get_or_insert_with(coreanimation::LayerShape::default);
                shape.path = path;
                shape.fill_color = fill;
                shape.stroke_color = stroke;
            }
        }
        layer_fn::SET_SHAPE_PROPS => {
            let dash = if x[4] != 0 && x[5] > 0 {
                read_doubles(core, x[4], (x[5] as usize).min(64))
                    .iter()
                    .map(|v| *v as f32)
                    .collect()
            } else {
                Vec::new()
            };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                let shape = layer.shape.get_or_insert_with(coreanimation::LayerShape::default);
                shape.line_width = (double_at(gate, 0) as f32).max(0.0);
                shape.fill_rule = if x[1] != 0 {
                    coreanimation::FillRule::EvenOdd
                } else {
                    coreanimation::FillRule::NonZero
                };
                shape.line_cap = match x[2] {
                    1 => coreanimation::LineCap::Round,
                    2 => coreanimation::LineCap::Square,
                    _ => coreanimation::LineCap::Butt,
                };
                shape.line_join = match x[3] {
                    1 => coreanimation::LineJoin::Round,
                    2 => coreanimation::LineJoin::Bevel,
                    _ => coreanimation::LineJoin::Miter,
                };
                shape.miter_limit = double_at(gate, 1) as f32;
                shape.dash_phase = double_at(gate, 2) as f32;
                shape.stroke_start = (double_at(gate, 3) as f32).clamp(0.0, 1.0);
                shape.stroke_end = (double_at(gate, 4) as f32).clamp(0.0, 1.0);
                shape.dash_pattern = dash;
            }
        }
        layer_fn::SET_TEXT => {
            let string = cstr(core, x[1]);
            let font_name = cstr(core, x[2]);
            let alignment = match x[3] {
                1 => coreanimation::TextAlignment::Left,
                2 => coreanimation::TextAlignment::Center,
                3 => coreanimation::TextAlignment::Right,
                4 => coreanimation::TextAlignment::Justified,
                _ => coreanimation::TextAlignment::Natural,
            };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.text = Some(coreanimation::LayerText {
                    string,
                    font_name,
                    font_size: (double_at(gate, 0) as f32).max(0.0),
                    color: color_at(gate, 1),
                    alignment,
                    wrapped: x[4] != 0,
                });
            }
        }
        layer_fn::SET_NAME => {
            let name = cstr(core, x[1]);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.name = name;
            }
        }
        layer_fn::SET_ZPOSITION => {
            let z = double_at(gate, 0) as f32;
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.z_position = z;
            }
        }
        layer_fn::SET_CONTENTS_GEOMETRY => {
            let contents_rect = rect_at(gate, 0);
            let contents_center = rect_at(gate, 4);
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.contents_rect = contents_rect;
                layer.contents_center = contents_center;
            }
        }
        layer_fn::SET_PROPS => {
            let flags = x[1];
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.needs_display_on_bounds_change = flags & 1 != 0;
                layer.draws_asynchronously = flags & 2 != 0;
                layer.should_rasterize = flags & 4 != 0;
                layer.allows_group_opacity = flags & 8 != 0;
                layer.allows_edge_antialiasing = flags & 16 != 0;
                layer.edge_antialiasing_mask = (x[2] as u32) & 0xF;
                layer.rasterization_scale = (double_at(gate, 0) as f32).max(0.0);
                layer.minification_filter_bias = double_at(gate, 1) as f32;
                layer.minification_filter = filter_of(x[3]);
                layer.magnification_filter = filter_of(x[4]);
            }
        }
        layer_fn::SET_MASK => {
            let mask = if x[1] != 0 {
                layer_id(&mut state, x[1])
                    .and_then(|id| state.uikit.guest_layer_clone(id))
                    .map(Box::new)
            } else {
                None
            };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.mask = mask;
            }
        }
        layer_fn::SET_SHADOW_PATH => {
            let path = if x[1] != 0 {
                state
                    .uikit
                    .wave2
                    .paths
                    .get(&x[1])
                    .map(|entry| entry.path.clone())
            } else {
                None
            };
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.shadow_path = path;
            }
        }
        layer_fn::SET_FILTERS => {
            let compositing = if x[1] != 0 {
                Some(cstr(core, x[1]))
            } else {
                None
            };
            let filters: Vec<String> = guest_addr_array(core, x[2], x[3])
                .iter()
                .map(|addr| cstr(core, *addr))
                .collect();
            let background_filters: Vec<String> = guest_addr_array(core, x[4], x[5])
                .iter()
                .map(|addr| cstr(core, *addr))
                .collect();
            if let Some(layer) = host_layer(&mut state, x[0]) {
                layer.compositing_filter = compositing;
                layer.filters = filters;
                layer.background_filters = background_filters;
            }
        }
        _ => {}
    }
    // Damage note for the next present: visual mutations
    // carry the layer's frame; hierarchy changes and
    // unresolvable layers force full-frame damage. The
    // present diff remains the safety net for anything
    // these notes miss (vacated regions, host-side edits).
    match index {
        layer_fn::SET_NAME => {}
        layer_fn::CREATED | layer_fn::BIND_VIEW | layer_fn::ADD | layer_fn::REMOVE => {
            state.present_damage_full = true;
        }
        _ => {
            let frame = layer_id(&mut state, x[0]).and_then(|id| {
                let root = state.uikit.guest_layer_root_of(id)?;
                state.uikit.guest_layer_mut(root, id).map(|l| l.frame)
            });
            match frame {
                Some(f) if f.width() > 0.0 && f.height() > 0.0 => {
                    state
                        .present_damage_rects
                        .push((f.x(), f.y(), f.width(), f.height()));
                }
                _ => state.present_damage_full = true,
            }
        }
    }
    // Every layer mutation above is a guest commit: post
    // it to the pacer so the presenter can fire vsync on
    // commit instead of waiting for a timer tick. The
    // early-return arms (media time, display-link
    // registration, image contexts) are not commits.
    let now = state.now_ns();
    state.pacer.post_commit(now, None);
    Ok(())
}

fn filter_of(value: u64) -> coreanimation::LayerFilter {
    match value {
        1 => coreanimation::LayerFilter::Nearest,
        2 => coreanimation::LayerFilter::Trilinear,
        _ => coreanimation::LayerFilter::Linear,
    }
}

/// Fire every registered, unpaused guest display link
/// once. Runs before each frame render so link callbacks
/// mutate layer state ahead of the draw. The pacer caps
/// link fires at one per 8 ms in commit-vsync mode, so
/// renders issued faster than the refresh do not run
/// guest link callbacks more often than vsync would.
///
/// The guest timestamp is the pacer fire's stamp on the
/// media-epoch clock (grid anchor 0): the latest grid
/// tick for an on-time or late fire, so a stall reports
/// the tick it passed rather than the late wall time,
/// and wall time for a commit-vsync early fire. The
/// guest link carries no frame count, so the fire's
/// tick advance stays in the pacer's count; the stamp
/// is the guest-visible half of the grid accounting.
pub(crate) fn tick_display_links(cell: &Rc<RefCell<HleState>>, core: &mut BridgeCore) {
    let (links, timestamp) = {
        let mut state = cell.borrow_mut();
        if state.display_links.is_empty() {
            return;
        }
        let now = state.now_ns();
        let Some(fire) = state.pacer.link_fire(now) else {
            return;
        };
        let links: Vec<u64> = state
            .display_links
            .iter()
            .filter(|(_, paused)| !**paused)
            .map(|(addr, _)| *addr)
            .collect();
        (links, fire.stamp_ns as f64 / 1_000_000_000.0)
    };
    for link in links {
        let _ = guest_call_full(cell, core, link, "gu_fire:", &[], &[timestamp]);
    }
}
