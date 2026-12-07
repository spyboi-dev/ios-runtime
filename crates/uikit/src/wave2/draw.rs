//! Wave 2 rendering: draw the view hierarchy into a context
//! using laid-out frames, with real content for labels,
//! images, controls, cells, and bars.

use super::containers;
use super::controls;
use super::text;
use super::*;
#[allow(unused_imports)]
use crate::*;
use coregraphics::{CGColor, CGContext, CGFont, CGRect, CGSize};
use std::collections::HashMap;

type DrawHook<'a> = &'a mut dyn FnMut(ViewId, &mut CGContext, CGRect) -> bool;

/// Draw the subtree rooted at `root` with parent-relative
/// frames from `frames`. The hook runs before host content
/// drawing for each view; returning true means the guest
/// drew the view's content (subviews still draw).
pub fn draw_hierarchy_frames(
    rt: &UIKitRuntime,
    root: ViewId,
    ctx: &mut CGContext,
    frames: &HashMap<ViewId, CGRect>,
    hook: DrawHook<'_>,
) -> Result<(), UIKitError> {
    let root_frame = frames
        .get(&root)
        .copied()
        .unwrap_or_else(|| rt.views.get(&root).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)));
    draw_view(rt, root, ctx, frames, root_frame, 1.0, hook);
    Ok(())
}

fn child_frame(rt: &UIKitRuntime, frames: &HashMap<ViewId, CGRect>, parent_abs: CGRect, parent: ViewId, child: ViewId) -> CGRect {
    let rel = frames
        .get(&child)
        .copied()
        .unwrap_or_else(|| rt.views.get(&child).map(|v| v.frame).unwrap_or(CGRect::new(0.0, 0.0, 0.0, 0.0)));
    let mut ox = parent_abs.x();
    let mut oy = parent_abs.y();
    if let Some(scroll) = rt.scroll_views.get(&parent) {
        ox -= scroll.content_offset.x;
        oy -= scroll.content_offset.y;
    }
    CGRect::new(ox + rel.x(), oy + rel.y(), rel.width(), rel.height())
}

fn draw_view(
    rt: &UIKitRuntime,
    view: ViewId,
    ctx: &mut CGContext,
    frames: &HashMap<ViewId, CGRect>,
    abs: CGRect,
    alpha: f32,
    hook: DrawHook<'_>,
) {
    let Some(state) = rt.views.get(&view) else {
        return;
    };
    if state.hidden || state.alpha <= 0.0 {
        return;
    }
    let ext = rt.view_ext(view);
    let alpha = alpha * state.alpha * state.layer.opacity;
    if alpha <= 0.0 {
        return;
    }
    // Transform: wrap the subtree in the view's affine
    // transform about its center.
    let transformed = ext.transform != [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    if transformed {
        ctx.save_state();
        let center = abs.center();
        ctx.translate_ctm(center.x, center.y);
        ctx.concat_ctm(coregraphics::CGAffineTransform {
            a: ext.transform[0] as f32,
            b: ext.transform[1] as f32,
            c: ext.transform[2] as f32,
            d: ext.transform[3] as f32,
            tx: ext.transform[4] as f32,
            ty: ext.transform[5] as f32,
        });
        ctx.translate_ctm(-center.x, -center.y);
    }
    let clip = ext.clips_to_bounds
        || state.layer.masks_to_bounds
        || rt.scroll_views.contains_key(&view)
        || rt.tables.contains_key(&view)
        || rt.collections.contains_key(&view)
        || rt.text_views.contains_key(&view);
    if clip {
        ctx.save_state();
        if state.layer.corner_radius > 0.5
            && (state.layer.masks_to_bounds || ext.clips_to_bounds)
        {
            ctx.clip_to_user_rounded_rect(
                abs,
                state.layer.corner_radius,
                state.layer.masked_corners,
            );
        } else {
            ctx.clip_to_user_rect(abs);
        }
    }
    // Guest drawRect: hook first; host content only when the
    // guest did not draw.
    let guest_drew = hook(view, ctx, abs);
    if !guest_drew {
        draw_view_content(rt, view, ctx, frames, abs, alpha);
    }
    // Sublayers with contents draw above the view content.
    draw_sublayers(rt, view, ctx, abs, alpha);
    // Subviews in order; buttons and search bars draw their
    // chrome subviews inline.
    let skip = inline_chrome_subviews(rt, view);
    for child in &state.subviews {
        if skip.contains(child) {
            continue;
        }
        let child_abs = child_frame(rt, frames, abs, view, *child);
        draw_view(rt, *child, ctx, frames, child_abs, alpha, hook);
    }
    // Scroll indicators above content.
    if rt.scroll_views.contains_key(&view) {
        draw_scroll_indicators(rt, view, ctx, abs, alpha);
    }
    if clip {
        ctx.restore_state();
    }
    if transformed {
        ctx.restore_state();
    }
}

fn inline_chrome_subviews(rt: &UIKitRuntime, view: ViewId) -> Vec<ViewId> {
    let mut skip = Vec::new();
    if let Some(be) = rt.wave2.button_ext.get(&view) {
        if let Some(label) = be.title_label {
            skip.push(label);
        }
        if let Some(image) = be.image_view {
            skip.push(image);
        }
    }
    if let Some(se) = rt.wave2.search_bar_ext.get(&view) {
        skip.push(se.text_field);
        skip.push(se.cancel_button);
        skip.push(se.segmented);
    }
    skip
}

fn with_alpha(color: CGColor, alpha: f32) -> CGColor {
    color.with_alpha(color.a * alpha)
}

fn fill_rect(ctx: &mut CGContext, rect: CGRect, color: CGColor, radius: f32) {
    fill_rect_corners(ctx, rect, color, radius, 0xF);
}

fn fill_rect_corners(ctx: &mut CGContext, rect: CGRect, color: CGColor, radius: f32, corners: u32) {
    ctx.set_fill_color(color);
    if radius > 0.5 {
        ctx.fill_rounded_rect_corners(
            rect,
            radius.min(rect.width() / 2.0).min(rect.height() / 2.0),
            corners,
        );
    } else {
        ctx.fill_rect(rect);
    }
}

fn stroke_rect(ctx: &mut CGContext, rect: CGRect, color: CGColor, width: f32, radius: f32) {
    stroke_rect_corners(ctx, rect, color, width, radius, 0xF);
}

fn stroke_rect_corners(
    ctx: &mut CGContext,
    rect: CGRect,
    color: CGColor,
    width: f32,
    radius: f32,
    corners: u32,
) {
    if width <= 0.0 {
        return;
    }
    ctx.set_stroke_color(color);
    ctx.set_line_width(width);
    // CGContext strokes inside the given rect.
    if radius > 0.5 {
        ctx.stroke_rounded_rect_corners(
            rect,
            radius.min(rect.width() / 2.0).min(rect.height() / 2.0),
            corners,
        );
    } else {
        ctx.stroke_rect(rect);
    }
}

fn draw_sublayers(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(state) = rt.views.get(&view) else {
        return;
    };
    let origin = coregraphics::CGPoint::new(
        abs.x() - state.layer.bounds_origin.x,
        abs.y() - state.layer.bounds_origin.y,
    );
    draw_layer_children(ctx, &state.layer.sublayers, origin, alpha);
}

/// Sublayers in stacking order: stable sort by zPosition,
/// ties keep insertion order.
fn draw_layer_children(
    ctx: &mut CGContext,
    sublayers: &[CALayer],
    origin: coregraphics::CGPoint,
    alpha: f32,
) {
    let mut order: Vec<usize> = (0..sublayers.len()).collect();
    order.sort_by(|a, b| {
        sublayers[*a]
            .z_position
            .partial_cmp(&sublayers[*b].z_position)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for index in order {
        draw_layer(ctx, &sublayers[index], origin, alpha);
    }
}

fn draw_layer(
    ctx: &mut CGContext,
    layer: &CALayer,
    parent_origin: coregraphics::CGPoint,
    alpha: f32,
) {
    if layer.hidden || layer.opacity <= 0.0 {
        return;
    }
    let alpha = alpha * layer.opacity;
    let rect = CGRect::new(
        parent_origin.x + layer.frame.x(),
        parent_origin.y + layer.frame.y(),
        layer.frame.width(),
        layer.frame.height(),
    );
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    // Transform: 2D projection of the CATransform3D about
    // the anchor point (host parity; the z terms flatten).
    let transformed = layer.transform != coreanimation::identity_transform();
    if transformed {
        ctx.save_state();
        let anchor = coregraphics::CGPoint::new(
            rect.x() + layer.anchor_point.x * rect.width(),
            rect.y() + layer.anchor_point.y * rect.height(),
        );
        ctx.translate_ctm(anchor.x, anchor.y);
        ctx.concat_ctm(coregraphics::CGAffineTransform {
            a: layer.transform[0],
            b: layer.transform[1],
            c: layer.transform[4],
            d: layer.transform[5],
            tx: layer.transform[12],
            ty: layer.transform[13],
        });
        ctx.translate_ctm(-anchor.x, -anchor.y);
    }
    // Shadow under the layer's own paint. The shadow
    // follows the shadow path when set, else the layer
    // rect; the radius blur is not modeled (hard edge,
    // host view-shadow parity).
    if layer.shadow_opacity > 0.0 {
        let shadow_color = layer.shadow_color.unwrap_or(CGColor::black());
        let shadow = with_alpha(shadow_color, alpha * layer.shadow_opacity);
        if let Some(path) = &layer.shadow_path {
            ctx.save_state();
            ctx.translate_ctm(
                rect.x() + layer.shadow_offset.width,
                rect.y() + layer.shadow_offset.height,
            );
            ctx.set_fill_color(shadow);
            fill_cgpath(ctx, path);
            ctx.restore_state();
        } else if layer.background_color.is_some()
            || layer.contents.is_some()
            || layer.gradient.is_some()
            || layer.shape.is_some()
            || layer.text.is_some()
        {
            let shadow_rect = CGRect::new(
                rect.x() + layer.shadow_offset.width,
                rect.y() + layer.shadow_offset.height,
                rect.width(),
                rect.height(),
            );
            fill_rect_corners(ctx, shadow_rect, shadow, layer.corner_radius, layer.masked_corners);
        }
    }
    if let Some(bg) = layer.background_color {
        fill_rect_corners(ctx, rect, with_alpha(bg, alpha), layer.corner_radius, layer.masked_corners);
    }
    // Contents, gradient, shape, text, and sublayers clip
    // to the rounded bounds when masksToBounds is set; a
    // mask layer clips to its rounded frame.
    let masked = layer.masks_to_bounds || layer.mask.is_some();
    if masked {
        ctx.save_state();
        if layer.masks_to_bounds {
            if layer.corner_radius > 0.5 {
                ctx.clip_to_user_rounded_rect(rect, layer.corner_radius, layer.masked_corners);
            } else {
                ctx.clip_to_user_rect(rect);
            }
        }
        if let Some(mask) = &layer.mask {
            let mask_rect = CGRect::new(
                rect.x() + mask.frame.x(),
                rect.y() + mask.frame.y(),
                mask.frame.width(),
                mask.frame.height(),
            );
            if mask.corner_radius > 0.5 {
                ctx.clip_to_user_rounded_rect(mask_rect, mask.corner_radius, mask.masked_corners);
            } else {
                ctx.clip_to_user_rect(mask_rect);
            }
        }
    }
    if let Some(gradient) = &layer.gradient {
        draw_layer_gradient(ctx, gradient, rect, alpha);
    }
    if let Some(contents) = &layer.contents {
        draw_layer_contents(ctx, layer, contents, rect, alpha);
    }
    if let Some(shape) = &layer.shape {
        draw_layer_shape(ctx, shape, rect, alpha);
    }
    if let Some(text) = &layer.text {
        draw_layer_text(ctx, text, rect, alpha);
    }
    let child_origin = coregraphics::CGPoint::new(
        rect.x() - layer.bounds_origin.x,
        rect.y() - layer.bounds_origin.y,
    );
    draw_layer_children(ctx, &layer.sublayers, child_origin, alpha);
    if masked {
        ctx.restore_state();
    }
    if layer.border_width > 0.0 {
        if let Some(border) = layer.border_color {
            stroke_rect_corners(
                ctx,
                rect,
                with_alpha(border, alpha),
                layer.border_width,
                layer.corner_radius,
                layer.masked_corners,
            );
        }
    }
    if transformed {
        ctx.restore_state();
    }
}

fn draw_layer_gradient(
    ctx: &mut CGContext,
    gradient: &coreanimation::CAGradientLayer,
    rect: CGRect,
    alpha: f32,
) {
    if gradient.colors.is_empty() {
        return;
    }
    let stops: Vec<(f32, CGColor)> = gradient
        .colors
        .iter()
        .enumerate()
        .map(|(index, color)| {
            let location = gradient
                .locations
                .get(index)
                .copied()
                .unwrap_or_else(|| {
                    if gradient.colors.len() > 1 {
                        index as f32 / (gradient.colors.len() - 1) as f32
                    } else {
                        0.0
                    }
                });
            (location, with_alpha(*color, alpha))
        })
        .collect();
    let Ok(cg_gradient) = coregraphics::CGGradient::new(stops) else {
        return;
    };
    let start = coregraphics::CGPoint::new(gradient.start_point.0, gradient.start_point.1);
    let end = coregraphics::CGPoint::new(gradient.end_point.0, gradient.end_point.1);
    match gradient.gradient_type {
        coreanimation::GradientType::Radial => {
            let center = coregraphics::CGPoint::new(
                rect.x() + start.x * rect.width(),
                rect.y() + start.y * rect.height(),
            );
            let dx = (end.x - start.x) * rect.width();
            let dy = (end.y - start.y) * rect.height();
            let radius = (dx * dx + dy * dy).sqrt().max(1.0);
            ctx.fill_radial_gradient(rect, &cg_gradient, center, 0.0, radius);
        }
        // Conic renders axial until the rasterizer grows an
        // angular sampler.
        _ => ctx.fill_linear_gradient_points(rect, &cg_gradient, start, end),
    }
}

fn draw_layer_contents(
    ctx: &mut CGContext,
    layer: &CALayer,
    contents: &coregraphics::CGImage,
    rect: CGRect,
    alpha: f32,
) {
    let cropped;
    let image = if (layer.contents_rect.width() - 1.0).abs() > f32::EPSILON
        || (layer.contents_rect.height() - 1.0).abs() > f32::EPSILON
        || layer.contents_rect.x().abs() > f32::EPSILON
        || layer.contents_rect.y().abs() > f32::EPSILON
    {
        cropped = contents.cropped_unit(layer.contents_rect);
        &cropped
    } else {
        contents
    };
    let scale = if layer.contents_scale > 0.0 {
        layer.contents_scale
    } else {
        1.0
    };
    let point_size = CGSize::new(image.width as f32 / scale, image.height as f32 / scale);
    let image_rect = match layer.contents_gravity.as_str() {
        "resizeAspect" => text::content_mode_rect(1, rect, point_size),
        "resizeAspectFill" => text::content_mode_rect(2, rect, point_size),
        "center" => text::content_mode_rect(4, rect, point_size),
        "top" => CGRect::new(
            rect.x() + (rect.width() - point_size.width) / 2.0,
            rect.y(),
            point_size.width,
            point_size.height,
        ),
        "bottom" => CGRect::new(
            rect.x() + (rect.width() - point_size.width) / 2.0,
            rect.max_y() - point_size.height,
            point_size.width,
            point_size.height,
        ),
        "left" => CGRect::new(
            rect.x(),
            rect.y() + (rect.height() - point_size.height) / 2.0,
            point_size.width,
            point_size.height,
        ),
        "right" => CGRect::new(
            rect.max_x() - point_size.width,
            rect.y() + (rect.height() - point_size.height) / 2.0,
            point_size.width,
            point_size.height,
        ),
        "topLeft" => CGRect::new(rect.x(), rect.y(), point_size.width, point_size.height),
        "topRight" => CGRect::new(
            rect.max_x() - point_size.width,
            rect.y(),
            point_size.width,
            point_size.height,
        ),
        "bottomLeft" => CGRect::new(
            rect.x(),
            rect.max_y() - point_size.height,
            point_size.width,
            point_size.height,
        ),
        "bottomRight" => CGRect::new(
            rect.max_x() - point_size.width,
            rect.max_y() - point_size.height,
            point_size.width,
            point_size.height,
        ),
        _ => rect,
    };
    if alpha < 1.0 {
        ctx.draw_image(&alpha_scaled(image, alpha), image_rect);
    } else {
        ctx.draw_image(image, image_rect);
    }
}

/// Fill a CGPath with the current fill color: subpaths
/// flatten to polygons (even-odd pairing per subpath).
fn fill_cgpath(ctx: &mut CGContext, path: &coregraphics::CGPath) {
    ctx.begin_path();
    for subpath in path.flattened_subpaths() {
        for (index, point) in subpath.iter().enumerate() {
            if index == 0 {
                ctx.move_to(*point);
            } else {
                ctx.line_to(*point);
            }
        }
        ctx.close_path();
    }
    ctx.fill_path();
}

fn draw_layer_shape(ctx: &mut CGContext, shape: &coreanimation::LayerShape, rect: CGRect, alpha: f32) {
    let Some(path) = &shape.path else {
        return;
    };
    ctx.save_state();
    ctx.translate_ctm(rect.x(), rect.y());
    if let Some(fill) = shape.fill_color {
        ctx.set_fill_color(with_alpha(fill, alpha));
        fill_cgpath(ctx, path);
    }
    if let Some(stroke) = shape.stroke_color {
        if shape.line_width > 0.0 {
            ctx.set_stroke_color(with_alpha(stroke, alpha));
            ctx.set_line_width(shape.line_width);
            ctx.begin_path();
            for subpath in path.flattened_subpaths() {
                for (index, point) in subpath.iter().enumerate() {
                    if index == 0 {
                        ctx.move_to(*point);
                    } else {
                        ctx.line_to(*point);
                    }
                }
                ctx.close_path();
            }
            ctx.stroke_path();
        }
    }
    ctx.restore_state();
}

fn draw_layer_text(ctx: &mut CGContext, text: &coreanimation::LayerText, rect: CGRect, alpha: f32) {
    if text.string.is_empty() {
        return;
    }
    let font = CGFont::styled(&text.font_name, text.font_size, 0.0, false, false, false);
    let color = with_alpha(text.color, alpha);
    let line_height = font.line_height();
    let mut y = rect.y();
    for paragraph in text.string.split('\n') {
        let lines: Vec<String> = if text.wrapped {
            wrap_text_lines(paragraph, &font, rect.width())
        } else {
            vec![paragraph.to_string()]
        };
        for line in lines {
            if y + line_height > rect.max_y() + line_height {
                return;
            }
            let width = font.measure_text(&line);
            let x = match text.alignment {
                coreanimation::TextAlignment::Center => rect.x() + (rect.width() - width) / 2.0,
                coreanimation::TextAlignment::Right => rect.max_x() - width,
                _ => rect.x(),
            };
            ctx.draw_text(&line, coregraphics::CGPoint::new(x, y), &font, color);
            y += line_height;
        }
    }
}

/// Greedy word wrap to a maximum line width.
fn wrap_text_lines(paragraph: &str, font: &CGFont, max_width: f32) -> Vec<String> {
    if max_width <= 0.0 {
        return vec![paragraph.to_string()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in paragraph.split(' ') {
        let candidate = if current.is_empty() {
            word.to_string()
        } else {
            format!("{current} {word}")
        };
        if font.measure_text(&candidate) <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(current);
            current = word.to_string();
        }
    }
    lines.push(current);
    lines
}

fn alpha_scaled(image: &coregraphics::CGImage, alpha: f32) -> coregraphics::CGImage {
    let mut pixels = image.pixels().to_vec();
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[3] = (chunk[3] as f32 * alpha) as u8;
    }
    coregraphics::CGImage::new(image.width, image.height, pixels).unwrap_or_else(|_| image.clone())
}

fn draw_view_content(
    rt: &UIKitRuntime,
    view: ViewId,
    ctx: &mut CGContext,
    frames: &HashMap<ViewId, CGRect>,
    abs: CGRect,
    alpha: f32,
) {
    let Some(state) = rt.views.get(&view) else {
        return;
    };
    let ext = rt.view_ext(view);
    // Shadow.
    let layer = &state.layer;
    if layer.shadow_opacity > 0.0 {
        let shadow_color = layer.shadow_color.unwrap_or(CGColor::black());
        let shadow = with_alpha(shadow_color, alpha * layer.shadow_opacity);
        if let Some(path) = &layer.shadow_path {
            ctx.save_state();
            ctx.translate_ctm(
                abs.x() + layer.shadow_offset.width,
                abs.y() + layer.shadow_offset.height,
            );
            ctx.set_fill_color(shadow);
            fill_cgpath(ctx, path);
            ctx.restore_state();
        } else {
            let shadow_rect = CGRect::new(
                abs.x() + layer.shadow_offset.width,
                abs.y() + layer.shadow_offset.height,
                abs.width(),
                abs.height(),
            );
            fill_rect_corners(ctx, shadow_rect, shadow, layer.corner_radius, layer.masked_corners);
        }
    }
    // Background: view color, pattern, or layer color.
    let radius = layer.corner_radius;
    if ext.background_pattern != 0 {
        if let Some(pattern) = rt.wave2.images.get(&ext.background_pattern) {
            draw_pattern(ctx, &pattern.image, abs, alpha);
        }
    } else if let Some(bg) = state.background_color.or(layer.background_color) {
        fill_rect_corners(ctx, abs, with_alpha(bg, alpha), radius, layer.masked_corners);
    }
    // Layer paint: gradient, contents, shape, text.
    if let Some(gradient) = &layer.gradient {
        draw_layer_gradient(ctx, gradient, abs, alpha);
    }
    if let Some(contents) = &layer.contents {
        draw_layer_contents(ctx, layer, contents, abs, alpha);
    }
    if let Some(shape) = &layer.shape {
        draw_layer_shape(ctx, shape, abs, alpha);
    }
    if let Some(text) = &layer.text {
        draw_layer_text(ctx, text, abs, alpha);
    }
    // Guest draw cache (pixels a guest drawRect: produced)
    // draws over the background and replaces class content.
    if let Some(cache) = &ext.draw_cache {
        ctx.draw_image(cache, abs);
    }
    // Class content.
    if ext.draw_cache.is_some() {
        // Guest drawing replaced the class content.
    } else if rt.labels.contains_key(&view) {
        draw_label(rt, view, ctx, abs, alpha);
    } else if rt.wave2.image_view_ext.contains_key(&view) {
        draw_image_view(rt, view, ctx, abs, alpha);
    } else if rt.buttons.contains_key(&view) {
        draw_button(rt, view, ctx, abs, alpha);
    } else if rt.tables.contains_key(&view) {
        draw_table(rt, view, ctx, frames, abs, alpha);
    } else if rt.collections.contains_key(&view) {
        draw_collection(rt, view, ctx, abs, alpha);
    } else if rt.wave2.cell_ext.contains_key(&view) {
        draw_cell(rt, view, ctx, abs, alpha);
    } else if rt.nav_bars.contains_key(&view) {
        draw_nav_bar(rt, view, ctx, abs, alpha);
    } else if rt.tab_bars.contains_key(&view) {
        draw_tab_bar(rt, view, ctx, abs, alpha);
    } else if rt.toolbars.contains_key(&view) {
        draw_toolbar(rt, view, ctx, abs, alpha);
    } else if rt.text_fields.contains_key(&view) {
        draw_text_field(rt, view, ctx, abs, alpha);
    } else if rt.text_views.contains_key(&view) {
        draw_text_view(rt, view, ctx, abs, alpha);
    } else if rt.search_bars.contains_key(&view) {
        draw_search_bar(rt, view, ctx, abs, alpha);
    } else if rt.switches.contains_key(&view) {
        draw_switch(rt, view, ctx, abs, alpha);
    } else if rt.sliders.contains_key(&view) {
        draw_slider(rt, view, ctx, abs, alpha);
    } else if rt.steppers.contains_key(&view) {
        draw_stepper(rt, view, ctx, abs, alpha);
    } else if rt.segmented_controls.contains_key(&view) {
        draw_segmented(rt, view, ctx, abs, alpha);
    } else if rt.progress_views.contains_key(&view) {
        draw_progress(rt, view, ctx, abs, alpha);
    } else if rt.activity_indicators.contains_key(&view) {
        draw_indicator(rt, view, ctx, abs, alpha);
    } else if rt.page_controls.contains_key(&view) {
        draw_page_control(rt, view, ctx, abs, alpha);
    } else if rt.visual_effect_views.contains_key(&view) {
        draw_visual_effect(rt, view, ctx, abs, alpha);
    } else if rt.refresh_controls.contains_key(&RefreshControlId(view.0)) {
        draw_refresh(rt, view, ctx, abs, alpha);
    }
    // Border above content.
    let border_width = if state.border_width > 0.0 {
        state.border_width
    } else {
        layer.border_width
    };
    let border_color = state.border_color.or(layer.border_color);
    if border_width > 0.0 {
        if let Some(color) = border_color {
            stroke_rect_corners(ctx, abs, with_alpha(color, alpha), border_width, radius, layer.masked_corners);
        }
    }
}

fn draw_pattern(ctx: &mut CGContext, image: &coregraphics::CGImage, rect: CGRect, alpha: f32) {
    if image.width == 0 || image.height == 0 {
        return;
    }
    let tile = if alpha < 1.0 {
        alpha_scaled(image, alpha)
    } else {
        image.clone()
    };
    let mut y = rect.y();
    while y < rect.max_y() {
        let mut x = rect.x();
        while x < rect.max_x() {
            ctx.draw_image(&tile, CGRect::new(x, y, image.width as f32, image.height as f32));
            x += image.width as f32;
        }
        y += image.height as f32;
    }
}

fn draw_label(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(label) = rt.labels.get(&view) else {
        return;
    };
    let ext = rt.wave2.label_ext.get(&view).cloned().unwrap_or_default();
    if let Some(runs) = &ext.attributed {
        if !runs.is_empty() {
            draw_attributed(rt, runs, ctx, abs, label.text_alignment, alpha);
            return;
        }
    }
    text::draw_label_into(rt, label, &ext, ctx, abs, alpha);
}

/// Draw attributed runs with wrapping.
fn draw_attributed(
    rt: &UIKitRuntime,
    runs: &[AttrRun],
    ctx: &mut CGContext,
    abs: CGRect,
    alignment: i32,
    alpha: f32,
) {
    let default_font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
    // Flatten into (word, font, color) pieces.
    let mut pieces: Vec<(String, CGFont, CGColor)> = Vec::new();
    for run in runs {
        let font = run.font.clone().unwrap_or_else(|| default_font.clone());
        let color = run.color.unwrap_or(CGColor::black());
        for (i, word) in run.text.split(' ').enumerate() {
            if i > 0 {
                pieces.push((" ".to_string(), font.clone(), color));
            }
            if !word.is_empty() {
                pieces.push((word.to_string(), font.clone(), color));
            }
        }
    }
    let width = abs.width();
    let mut lines: Vec<Vec<(String, CGFont, CGColor)>> = Vec::new();
    let mut line: Vec<(String, CGFont, CGColor)> = Vec::new();
    let mut line_width = 0.0f32;
    for piece in pieces {
        let w = piece.1.measure_text(&piece.0);
        if line_width + w > width && !line.is_empty() {
            lines.push(std::mem::take(&mut line));
            line_width = 0.0;
            if piece.0 == " " {
                continue;
            }
        }
        line_width += w;
        line.push(piece);
    }
    if !line.is_empty() {
        lines.push(line);
    }
    let line_height = lines
        .iter()
        .flat_map(|l| l.iter().map(|p| p.1.line_height()))
        .fold(0.0f32, f32::max)
        .max(1.0);
    let block_height = line_height * lines.len() as f32;
    let mut y = abs.y() + (abs.height() - block_height) / 2.0;
    let _ = rt;
    for line in lines {
        let total: f32 = line.iter().map(|p| p.1.measure_text(&p.0)).sum();
        let mut x = match alignment {
            1 => abs.x() + (abs.width() - total) / 2.0,
            2 => abs.x() + abs.width() - total,
            _ => abs.x(),
        };
        for (word, font, color) in line {
            ctx.draw_text(&word, coregraphics::CGPoint::new(x, y), &font, with_alpha(color, alpha));
            x += font.measure_text(&word);
        }
        y += line_height;
    }
}

fn draw_image_view(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let handle = text::current_image_handle(rt, view);
    if handle == 0 {
        return;
    }
    let Some(image) = rt.wave2.images.get(&handle) else {
        return;
    };
    let ext = rt.view_ext(view);
    let point_size = controls::image_point_size(rt, handle);
    let rect = text::content_mode_rect(ext.content_mode, abs, point_size);
    let tint = rt.effective_tint(view);
    text::draw_image_into(ctx, image, rect, Some(tint), alpha);
}

fn draw_button(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(be) = rt.wave2.button_ext.get(&view).cloned() else {
        // Lib-created button without Wave 2 state: draw the
        // lib model's title.
        if let Some(button) = rt.buttons.get(&view) {
            if !button.title.is_empty() {
                let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
                let width = font.measure_text(&button.title);
                ctx.draw_text(
                    &button.title,
                    coregraphics::CGPoint::new(
                        abs.x() + (abs.width() - width) / 2.0,
                        abs.y() + (abs.height() - font.line_height()) / 2.0,
                    ),
                    &font,
                    with_alpha(button.title_color, alpha),
                );
            }
        }
        return;
    };
    let state = rt.views.get(&view);
    let radius = state.map(|s| s.layer.corner_radius).unwrap_or(0.0);
    // Background image or configuration background.
    let mut drew_background = false;
    if let Some(bg) = be.background_image {
        if let Some(image) = rt.wave2.images.get(&bg) {
            text::draw_image_into(ctx, image, abs, None, alpha);
            drew_background = true;
        }
    }
    if !drew_background {
        if let Some(color) = be.config_base_bg {
            let corner = if radius > 0.5 { radius } else { 8.0 };
            fill_rect(ctx, abs, with_alpha(color, alpha), corner);
        }
    }
    let bounds = controls::RectF {
        x: abs.x(),
        y: abs.y(),
        w: abs.width(),
        h: abs.height(),
    };
    let (_content, title_rect, image_rect) = controls::button_layout(rt, view, bounds);
    // Image.
    if let Some(image_handle) = be.image {
        if let Some(image) = rt.wave2.images.get(&image_handle) {
            let rect = CGRect::new(image_rect.x, image_rect.y, image_rect.w, image_rect.h);
            let tint = rt.effective_tint(view);
            text::draw_image_into(ctx, image, rect, Some(tint), alpha);
        }
    }
    // Title.
    if !be.attributed_titles.is_empty() {
        if let Some(runs) = be.attributed_titles.get(&0) {
            let rect = CGRect::new(title_rect.x, title_rect.y, title_rect.w, title_rect.h);
            draw_attributed(rt, runs, ctx, rect, 1, alpha);
            return;
        }
    }
    if !be.title.is_empty() {
        let title_color = be
            .title_colors
            .get(&0)
            .copied()
            .or(be.config_base_fg)
            .unwrap_or_else(|| rt.effective_tint(view));
        let font = be
            .title_label
            .and_then(|l| rt.labels.get(&l))
            .map(|l| l.font.clone())
            .unwrap_or_else(|| CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false));
        let width = font.measure_text(&be.title);
        let x = title_rect.x + (title_rect.w - width) / 2.0;
        let y = title_rect.y + (title_rect.h - font.line_height()) / 2.0;
        ctx.draw_text(&be.title, coregraphics::CGPoint::new(x, y), &font, with_alpha(title_color, alpha));
    }
}

fn draw_table(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, _frames: &HashMap<ViewId, CGRect>, abs: CGRect, alpha: f32) {
    let Some(te) = rt.wave2.table_ext.get(&view).cloned() else {
        return;
    };
    let offset = rt.scroll_views.get(&view).map(|s| s.content_offset).unwrap_or(coregraphics::CGPoint::new(0.0, 0.0));
    // Section header/footer titles and separator lines.
    let mut y = abs.y() - offset.y;
    for section in 0..te.counts.len() {
        let header_height = controls::table_header_height(rt, view, section);
        if header_height > 0.0 {
            let header_rect = CGRect::new(abs.x(), y, abs.width(), header_height);
            if te.style == 1 {
                fill_rect(ctx, header_rect, with_alpha(CGColor::new(0.95, 0.95, 0.97, 1.0), alpha), 0.0);
            }
            if let Some(title) = rt.tables.get(&view).and_then(|t| t.header_titles.get(section).cloned().flatten()) {
                let font = CGFont::styled(".SFUI-Regular", 13.0, 0.0, false, false, false);
                ctx.draw_text(
                    &title.to_uppercase(),
                    coregraphics::CGPoint::new(abs.x() + 16.0, y + (header_height - font.line_height()) / 2.0),
                    &font,
                    with_alpha(CGColor::new(0.42, 0.42, 0.45, 1.0), alpha),
                );
            }
            y += header_height;
        }
        let rows = te.counts[section];
        for row in 0..rows {
            let height = controls::table_row_height(rt, view, section, row);
            y += height;
            if te.separator_style != 0 && y < abs.max_y() {
                ctx.set_fill_color(with_alpha(te.separator_color, alpha));
                ctx.fill_rect(CGRect::new(
                    abs.x() + te.separator_inset.1,
                    y - 0.5,
                    (abs.width() - te.separator_inset.1 - te.separator_inset.3).max(0.0),
                    0.5,
                ));
            }
        }
        let footer_height = controls::table_footer_height(rt, view, section);
        if footer_height > 0.0 {
            if let Some(title) = rt.tables.get(&view).and_then(|t| t.footer_titles.get(section).cloned().flatten()) {
                let font = CGFont::styled(".SFUI-Regular", 13.0, 0.0, false, false, false);
                ctx.draw_text(
                    &title,
                    coregraphics::CGPoint::new(abs.x() + 16.0, y + 4.0),
                    &font,
                    with_alpha(CGColor::new(0.42, 0.42, 0.45, 1.0), alpha),
                );
            }
            y += footer_height;
        }
    }
}

fn draw_collection(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let _ = (rt, view, ctx, abs, alpha);
}

fn draw_cell(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(ce) = rt.wave2.cell_ext.get(&view).cloned() else {
        return;
    };
    // Selection / highlight background.
    if ce.selected && ce.selection_style != 0 {
        fill_rect(ctx, abs, with_alpha(CGColor::new(0.85, 0.85, 0.87, 1.0), alpha), 0.0);
    } else if ce.highlighted && ce.selection_style != 0 {
        fill_rect(ctx, abs, with_alpha(CGColor::new(0.92, 0.92, 0.94, 1.0), alpha), 0.0);
    }
    // Content configuration text.
    if ce.content_configuration != 0 {
        if let Some(content) = rt.wave2.list_contents.get(&ce.content_configuration) {
            let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
            let mut x = abs.x() + 16.0;
            if let Some(image_handle) = content.image {
                if let Some(image) = rt.wave2.images.get(&image_handle) {
                    let rect = CGRect::new(x, abs.y() + (abs.height() - 29.0) / 2.0, 29.0, 29.0);
                    text::draw_image_into(ctx, image, rect, Some(rt.effective_tint(view)), alpha);
                    x += 41.0;
                }
            }
            if let Some(text) = &content.text {
                let y = if content.secondary_text.is_none() {
                    abs.y() + (abs.height() - font.line_height()) / 2.0
                } else {
                    abs.y() + abs.height() / 2.0 - font.line_height()
                };
                ctx.draw_text(text, coregraphics::CGPoint::new(x, y), &font, with_alpha(CGColor::black(), alpha));
            }
            if let Some(secondary) = &content.secondary_text {
                let small = CGFont::styled(".SFUI-Regular", 12.0, 0.0, false, false, false);
                ctx.draw_text(
                    secondary,
                    coregraphics::CGPoint::new(x, abs.y() + abs.height() / 2.0 + 2.0),
                    &small,
                    with_alpha(CGColor::new(0.42, 0.42, 0.45, 1.0), alpha),
                );
            }
        }
    }
    // Accessory.
    if ce.accessory_view.is_none() {
        match ce.accessory_type {
            1 => {
                // Disclosure chevron.
                let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
                ctx.draw_text(
                    "\u{203a}",
                    coregraphics::CGPoint::new(abs.max_x() - 24.0, abs.y() + (abs.height() - font.line_height()) / 2.0),
                    &font,
                    with_alpha(CGColor::new(0.78, 0.78, 0.80, 1.0), alpha),
                );
            }
            3 => {
                // Checkmark.
                let font = CGFont::styled(".SFUI-Regular", 17.0, 0.6, false, false, false);
                ctx.draw_text(
                    "\u{2713}",
                    coregraphics::CGPoint::new(abs.max_x() - 32.0, abs.y() + (abs.height() - font.line_height()) / 2.0),
                    &font,
                    with_alpha(rt.effective_tint(view), alpha),
                );
            }
            4 => {
                let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
                ctx.draw_text(
                    "\u{24d8}",
                    coregraphics::CGPoint::new(abs.max_x() - 32.0, abs.y() + (abs.height() - font.line_height()) / 2.0),
                    &font,
                    with_alpha(rt.effective_tint(view), alpha),
                );
            }
            _ => {}
        }
    }
}


fn bar_background(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    // The view background was already filled when set; bars
    // without an explicit background get the system material.
    let state = rt.views.get(&view);
    let has_bg = state.map(|s| s.background_color.is_some()).unwrap_or(false);
    if !has_bg {
        let dark = rt.effective_traits(view).style == 2;
        let material = if dark {
            CGColor::new(0.11, 0.11, 0.12, 0.92)
        } else {
            CGColor::new(0.97, 0.97, 0.98, 0.92)
        };
        fill_rect(ctx, abs, with_alpha(material, alpha), 0.0);
    }
    // Hairline separator.
    let dark = rt.effective_traits(view).style == 2;
    let line = if dark {
        CGColor::new(0.25, 0.25, 0.27, 1.0)
    } else {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    };
    ctx.set_fill_color(with_alpha(line, alpha));
    ctx.fill_rect(CGRect::new(abs.x(), abs.max_y() - 0.5, abs.width(), 0.5));
}

fn draw_bar_item(rt: &UIKitRuntime, handle: u64, ctx: &mut CGContext, rect: CGRect, alpha: f32, tint: CGColor) {
    let ext = rt.wave2.bar_item_ext.get(&handle).cloned().unwrap_or_default();
    if ext.hidden {
        return;
    }
    if let Some(custom) = ext.custom_view {
        let _ = custom;
        return;
    }
    if ext.image != 0 {
        if let Some(image) = rt.wave2.images.get(&ext.image) {
            let size = controls::image_point_size(rt, ext.image);
            let image_rect = CGRect::new(
                rect.x() + (rect.width() - size.width) / 2.0,
                rect.y() + (rect.height() - size.height) / 2.0,
                size.width,
                size.height,
            );
            let item_tint = ext.tint_color.unwrap_or(tint);
            text::draw_image_into(ctx, image, image_rect, Some(item_tint), alpha);
        }
        return;
    }
    let title = containers::bar_item_title(rt, handle);
    if title.is_empty() {
        return;
    }
    let weight = if ext.style == 2 { 0.6 } else { 0.0 };
    let font = CGFont::styled(".SFUI-Regular", 17.0, weight, false, false, false);
    let enabled = rt.bar_button_items.get(&handle).map(|i| i.enabled).unwrap_or(true);
    let color = if enabled {
        ext.tint_color.unwrap_or(tint)
    } else {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    };
    let width = font.measure_text(&title);
    ctx.draw_text(
        &title,
        coregraphics::CGPoint::new(rect.x() + (rect.width() - width) / 2.0, rect.y() + (rect.height() - font.line_height()) / 2.0),
        &font,
        with_alpha(color, alpha),
    );
    if !ext.badge.is_empty() {
        draw_badge(ctx, &ext.badge, rect.max_x() - 8.0, rect.y() + 8.0, alpha);
    }
}

fn draw_badge(ctx: &mut CGContext, text: &str, cx: f32, cy: f32, alpha: f32) {
    let font = CGFont::styled(".SFUI-Regular", 11.0, 0.6, false, false, false);
    let width = (font.measure_text(text) + 8.0).max(16.0);
    let rect = CGRect::new(cx - width / 2.0, cy - 8.0, width, 16.0);
    fill_rect(ctx, rect, with_alpha(CGColor::new(1.0, 0.23, 0.19, 1.0), alpha), 8.0);
    let tw = font.measure_text(text);
    ctx.draw_text(
        text,
        coregraphics::CGPoint::new(cx - tw / 2.0, cy - font.line_height() / 2.0),
        &font,
        with_alpha(CGColor::white(), alpha),
    );
}

fn draw_nav_bar(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    bar_background(rt, view, ctx, abs, alpha);
    let (title_rect, back_rect, items) = containers::nav_bar_layout(rt, view, abs);
    let tint = rt.effective_tint(view);
    let dark = rt.effective_traits(view).style == 2;
    let text_color = if dark { CGColor::white() } else { CGColor::black() };
    let bar = rt.nav_bars.get(&view);
    let large = bar.map(|b| b.prefers_large_titles).unwrap_or(false);
    // Back button.
    if let Some(back) = back_rect {
        let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
        ctx.draw_text(
            "\u{2039}",
            coregraphics::CGPoint::new(back.x() + 8.0, back.y() + (back.height() - font.line_height()) / 2.0),
            &font,
            with_alpha(tint, alpha),
        );
        let (_, live_back) = containers::nav_bar_titles(rt, view);
        if let Some(title) = live_back.or_else(|| bar.and_then(|b| b.back_button_title.clone())) {
            ctx.draw_text(
                &title,
                coregraphics::CGPoint::new(back.x() + 20.0, back.y() + (back.height() - font.line_height()) / 2.0),
                &font,
                with_alpha(tint, alpha),
            );
        }
    }
    // Title (live from the stack top).
    let (live_title, _) = containers::nav_bar_titles(rt, view);
    let title = if live_title.is_empty() {
        bar.map(|b| b.title.clone()).unwrap_or_default()
    } else {
        live_title
    };
    if !title.is_empty() {
        if large {
            let font = CGFont::styled(".SFUI-Regular", 34.0, 0.7, false, false, false);
            ctx.draw_text(
                &title,
                coregraphics::CGPoint::new(abs.x() + 16.0, abs.y() + 47.0 + 8.0),
                &font,
                with_alpha(text_color, alpha),
            );
        } else {
            let font = CGFont::styled(".SFUI-Regular", 17.0, 0.6, false, false, false);
            let width = font.measure_text(&title);
            ctx.draw_text(
                &title,
                coregraphics::CGPoint::new(title_rect.x() + (title_rect.width() - width) / 2.0, title_rect.y() + (title_rect.height() - font.line_height()) / 2.0),
                &font,
                with_alpha(text_color, alpha),
            );
        }
    }
    for (handle, rect) in items {
        draw_bar_item(rt, handle, ctx, rect, alpha, tint);
    }
}

fn draw_tab_bar(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    // Tab bars put the hairline on top.
    let state = rt.views.get(&view);
    let has_bg = state.map(|s| s.background_color.is_some()).unwrap_or(false);
    let dark = rt.effective_traits(view).style == 2;
    if !has_bg {
        let material = if dark {
            CGColor::new(0.11, 0.11, 0.12, 0.92)
        } else {
            CGColor::new(0.97, 0.97, 0.98, 0.92)
        };
        fill_rect(ctx, abs, with_alpha(material, alpha), 0.0);
    }
    let line = if dark {
        CGColor::new(0.25, 0.25, 0.27, 1.0)
    } else {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    };
    ctx.set_fill_color(with_alpha(line, alpha));
    ctx.fill_rect(CGRect::new(abs.x(), abs.y(), abs.width(), 0.5));
    let tint = rt.effective_tint(view);
    let unselected = rt
        .wave2
        .tab_bar_ext
        .get(&view)
        .and_then(|e| e.unselected_tint_color)
        .unwrap_or(CGColor::new(0.56, 0.56, 0.58, 1.0));
    let selected = rt.tab_bars.get(&view).and_then(|b| b.selected_item);
    let ext = rt.wave2.tab_bar_ext.get(&view).cloned().unwrap_or_default();
    for (index, rect) in containers::tab_bar_layout(rt, view, abs) {
        let is_selected = selected == Some(index);
        let color = if is_selected { tint } else { unselected };
        let handle = ext.item_handles.get(index).copied().unwrap_or(0);
        let item_ext = rt.wave2.tab_item_ext.get(&handle).cloned().unwrap_or_default();
        let title = rt
            .tab_bars
            .get(&view)
            .and_then(|b| b.items.get(index))
            .map(|i| i.title.clone())
            .unwrap_or_default();
        let image_handle = if is_selected && item_ext.selected_image != 0 {
            item_ext.selected_image
        } else {
            item_ext.image
        };
        if image_handle != 0 {
            if let Some(image) = rt.wave2.images.get(&image_handle) {
                let size = controls::image_point_size(rt, image_handle);
                let image_rect = CGRect::new(
                    rect.x() + (rect.width() - size.width) / 2.0,
                    rect.y() + 6.0,
                    size.width,
                    size.height.min(25.0),
                );
                text::draw_image_into(ctx, image, image_rect, Some(color), alpha);
            }
        }
        if !title.is_empty() {
            let font = CGFont::styled(".SFUI-Regular", 10.0, 0.0, false, false, false);
            let width = font.measure_text(&title);
            ctx.draw_text(
                &title,
                coregraphics::CGPoint::new(rect.x() + (rect.width() - width) / 2.0, rect.y() + 33.0),
                &font,
                with_alpha(color, alpha),
            );
        }
        let badge = rt
            .tab_bars
            .get(&view)
            .and_then(|b| b.items.get(index))
            .and_then(|i| i.badge.clone());
        if let Some(badge) = badge {
            draw_badge(ctx, &badge, rect.x() + rect.width() / 2.0 + 12.0, rect.y() + 10.0, alpha);
        }
    }
}

fn draw_toolbar(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let state = rt.views.get(&view);
    let has_bg = state.map(|s| s.background_color.is_some()).unwrap_or(false);
    let dark = rt.effective_traits(view).style == 2;
    if !has_bg {
        let material = if dark {
            CGColor::new(0.11, 0.11, 0.12, 0.92)
        } else {
            CGColor::new(0.97, 0.97, 0.98, 0.92)
        };
        fill_rect(ctx, abs, with_alpha(material, alpha), 0.0);
    }
    let line = if dark {
        CGColor::new(0.25, 0.25, 0.27, 1.0)
    } else {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    };
    ctx.set_fill_color(with_alpha(line, alpha));
    ctx.fill_rect(CGRect::new(abs.x(), abs.y(), abs.width(), 0.5));
    let tint = rt.effective_tint(view);
    for (handle, rect) in containers::toolbar_layout(rt, view, abs) {
        draw_bar_item(rt, handle, ctx, rect, alpha, tint);
    }
}

fn draw_text_field(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(fe) = rt.wave2.text_field_ext.get(&view).cloned() else {
        return;
    };
    // Border.
    match fe.border_style {
        1 => stroke_rect(ctx, abs, with_alpha(CGColor::new(0.78, 0.78, 0.80, 1.0), alpha), 0.5, 0.0),
        2 => {
            stroke_rect(ctx, abs, with_alpha(CGColor::new(0.78, 0.78, 0.80, 1.0), alpha), 0.5, 0.0);
            ctx.set_fill_color(with_alpha(CGColor::new(0.0, 0.0, 0.0, 0.08), alpha));
            ctx.fill_rect(CGRect::new(abs.x(), abs.y(), abs.width(), 1.0));
        }
        3 => stroke_rect(ctx, abs, with_alpha(CGColor::new(0.78, 0.78, 0.80, 1.0), alpha), 0.5, 6.0),
        _ => {}
    }
    let font = fe.font.clone();
    let text = if fe.secure_entry {
        "\u{2022}".repeat(fe.text.chars().count())
    } else {
        fe.text.clone()
    };
    let (shown, color) = if text.is_empty() {
        (fe.placeholder.clone(), CGColor::new(0.78, 0.78, 0.80, 1.0))
    } else {
        (text, fe.text_color)
    };
    if !shown.is_empty() {
        let width = font.measure_text(&shown);
        let x = match fe.alignment {
            1 => abs.x() + (abs.width() - width) / 2.0,
            2 => abs.x() + abs.width() - width - 8.0,
            _ => abs.x() + 8.0,
        };
        let y = abs.y() + (abs.height() - font.line_height()) / 2.0;
        ctx.draw_text(&shown, coregraphics::CGPoint::new(x, y), &font, with_alpha(color, alpha));
    }
    // Cursor when first responder.
    if rt.first_responder == Some(view) {
        let shown_width = if fe.text.is_empty() {
            0.0
        } else {
            font.measure_text(&shown)
        };
        let x = match fe.alignment {
            1 => abs.x() + (abs.width() - shown_width) / 2.0 + shown_width + 1.0,
            2 => abs.x() + abs.width() - 7.0,
            _ => abs.x() + 8.0 + shown_width + 1.0,
        };
        ctx.set_fill_color(with_alpha(rt.effective_tint(view), alpha));
        ctx.fill_rect(CGRect::new(x, abs.y() + 6.0, 2.0, (abs.height() - 12.0).max(4.0)));
    }
}

fn draw_text_view(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(te) = rt.wave2.text_view_ext.get(&view).cloned() else {
        return;
    };
    let offset = rt.scroll_views.get(&view).map(|s| s.content_offset).unwrap_or(coregraphics::CGPoint::new(0.0, 0.0));
    let inset = te.text_container_inset;
    let text_rect = CGRect::new(
        abs.x() + inset.1 + 5.0,
        abs.y() + inset.0 - offset.y,
        (abs.width() - inset.1 - inset.3 - 10.0).max(0.0),
        abs.height(),
    );
    if let Some(runs) = &te.attributed_text {
        if !runs.is_empty() {
            let rect = CGRect::new(text_rect.x(), text_rect.y(), text_rect.width(), abs.height());
            draw_attributed(rt, runs, ctx, rect, te.alignment as i32, alpha);
            return;
        }
    }
    let lines = text::wrap_text(&te.text, &te.font, text_rect.width());
    let mut y = text_rect.y();
    for line in lines {
        let width = te.font.measure_text(&line);
        let x = match te.alignment {
            1 => text_rect.x() + (text_rect.width() - width) / 2.0,
            2 => text_rect.x() + text_rect.width() - width,
            _ => text_rect.x(),
        };
        ctx.draw_text(&line, coregraphics::CGPoint::new(x, y), &te.font, with_alpha(te.text_color, alpha));
        y += te.font.line_height();
        if y > abs.max_y() {
            break;
        }
    }
}

fn draw_search_bar(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(se) = rt.wave2.search_bar_ext.get(&view).cloned() else {
        return;
    };
    // Field background.
    let field_height = 36.0;
    let scope_height = if se.shows_scope_bar { 32.0 } else { 0.0 };
    let field_y = abs.y() + (abs.height() - scope_height - field_height) / 2.0;
    let cancel_width = if se.shows_cancel { 64.0 } else { 0.0 };
    let field_rect = CGRect::new(abs.x() + 8.0, field_y, (abs.width() - 16.0 - cancel_width).max(0.0), field_height);
    fill_rect(ctx, field_rect, with_alpha(CGColor::new(0.47, 0.47, 0.50, 0.12), alpha), 10.0);
    // Magnifier + text.
    let font = CGFont::styled(".SFUI-Regular", 17.0, 0.0, false, false, false);
    ctx.draw_text(
        "\u{1f50d}",
        coregraphics::CGPoint::new(field_rect.x() + 8.0, field_rect.y() + (field_height - font.line_height()) / 2.0),
        &font,
        with_alpha(CGColor::new(0.56, 0.56, 0.58, 1.0), alpha),
    );
    let (text, placeholder) = rt
        .wave2
        .text_field_ext
        .get(&se.text_field)
        .map(|f| (f.text.clone(), f.placeholder.clone()))
        .unwrap_or_default();
    let (shown, color) = if text.is_empty() {
        (if placeholder.is_empty() { "Search".to_string() } else { placeholder }, CGColor::new(0.56, 0.56, 0.58, 1.0))
    } else {
        (text, CGColor::black())
    };
    ctx.draw_text(
        &shown,
        coregraphics::CGPoint::new(field_rect.x() + 32.0, field_rect.y() + (field_height - font.line_height()) / 2.0),
        &font,
        with_alpha(color, alpha),
    );
    if se.shows_cancel {
        let tint = rt.effective_tint(view);
        ctx.draw_text(
            "Cancel",
            coregraphics::CGPoint::new(field_rect.max_x() + 8.0, field_rect.y() + (field_height - font.line_height()) / 2.0),
            &font,
            with_alpha(tint, alpha),
        );
    }
    if se.shows_scope_bar && !se.scope_titles.is_empty() {
        let scope_rect = CGRect::new(abs.x() + 8.0, abs.max_y() - scope_height + 4.0, abs.width() - 16.0, 28.0);
        draw_segmented_rect(ctx, &se.scope_titles, se.selected_scope, scope_rect, alpha, rt.effective_tint(view));
    }
}

fn draw_segmented_rect(ctx: &mut CGContext, titles: &[String], selected: i64, rect: CGRect, alpha: f32, tint: CGColor) {
    if titles.is_empty() {
        return;
    }
    fill_rect(ctx, rect, with_alpha(CGColor::new(0.47, 0.47, 0.50, 0.12), alpha), 8.0);
    let segment_width = rect.width() / titles.len() as f32;
    let font = CGFont::styled(".SFUI-Regular", 13.0, 0.0, false, false, false);
    for (index, title) in titles.iter().enumerate() {
        let segment = CGRect::new(rect.x() + index as f32 * segment_width, rect.y(), segment_width, rect.height());
        if index as i64 == selected {
            fill_rect(
                ctx,
                CGRect::new(segment.x() + 2.0, segment.y() + 2.0, segment.width() - 4.0, segment.height() - 4.0),
                with_alpha(CGColor::white(), alpha),
                6.0,
            );
        }
        let width = font.measure_text(title);
        ctx.draw_text(
            title,
            coregraphics::CGPoint::new(segment.x() + (segment.width() - width) / 2.0, segment.y() + (segment.height() - font.line_height()) / 2.0),
            &font,
            with_alpha(CGColor::black(), alpha),
        );
        let _ = tint;
    }
}

fn draw_segmented(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(se) = rt.wave2.segmented_ext.get(&view).cloned() else {
        return;
    };
    let titles: Vec<String> = se.segments.iter().map(|s| s.title.clone().unwrap_or_default()).collect();
    draw_segmented_rect(ctx, &titles, se.selected, abs, alpha, rt.effective_tint(view));
    // Segment images overlay titles when present.
    if !se.segments.is_empty() {
        let segment_width = abs.width() / se.segments.len() as f32;
        for (index, segment) in se.segments.iter().enumerate() {
            if let Some(image_handle) = segment.image {
                if let Some(image) = rt.wave2.images.get(&image_handle) {
                    let size = controls::image_point_size(rt, image_handle);
                    let rect = CGRect::new(
                        abs.x() + index as f32 * segment_width + (segment_width - size.width) / 2.0,
                        abs.y() + (abs.height() - size.height) / 2.0,
                        size.width,
                        size.height,
                    );
                    text::draw_image_into(ctx, image, rect, Some(rt.effective_tint(view)), alpha);
                }
            }
        }
    }
}

fn draw_switch(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(se) = rt.wave2.switch_ext.get(&view).cloned() else {
        return;
    };
    let track = CGRect::new(abs.x(), abs.y() + (abs.height() - 31.0) / 2.0, abs.width().min(51.0), 31.0);
    let on_color = se.on_tint.unwrap_or(CGColor::new(0.20, 0.78, 0.35, 1.0));
    let off_color = se.tint_color.unwrap_or(CGColor::new(0.90, 0.90, 0.92, 1.0));
    fill_rect(ctx, track, with_alpha(if se.on { on_color } else { off_color }, alpha), 15.5);
    let thumb_size = 27.0;
    let thumb_x = if se.on {
        track.max_x() - thumb_size - 2.0
    } else {
        track.x() + 2.0
    };
    let thumb = CGRect::new(thumb_x, track.y() + 2.0, thumb_size, thumb_size);
    let thumb_color = se.thumb_tint.unwrap_or(CGColor::white());
    fill_rect(ctx, thumb, with_alpha(thumb_color, alpha), thumb_size / 2.0);
    stroke_rect(ctx, thumb, with_alpha(CGColor::new(0.0, 0.0, 0.0, 0.08), alpha), 0.5, thumb_size / 2.0);
}

fn draw_slider(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(se) = rt.wave2.slider_ext.get(&view).cloned() else {
        return;
    };
    let track_y = abs.y() + abs.height() / 2.0;
    let range = (se.max - se.min).max(f32::EPSILON);
    let fraction = ((se.value - se.min) / range).clamp(0.0, 1.0);
    let thumb_x = abs.x() + 14.0 + fraction * (abs.width() - 28.0).max(0.0);
    // Track.
    ctx.set_fill_color(with_alpha(se.maximum_tint.unwrap_or(CGColor::new(0.90, 0.90, 0.92, 1.0)), alpha));
    ctx.fill_rect(CGRect::new(abs.x() + 2.0, track_y - 2.0, (abs.width() - 4.0).max(0.0), 4.0));
    ctx.set_fill_color(with_alpha(se.minimum_tint.unwrap_or(rt.effective_tint(view)), alpha));
    ctx.fill_rect(CGRect::new(abs.x() + 2.0, track_y - 2.0, (thumb_x - abs.x() - 2.0).max(0.0), 4.0));
    // Thumb.
    let thumb = CGRect::new(thumb_x - 14.0, track_y - 14.0, 28.0, 28.0);
    fill_rect(ctx, thumb, with_alpha(se.thumb_tint.unwrap_or(CGColor::white()), alpha), 14.0);
    stroke_rect(ctx, thumb, with_alpha(CGColor::new(0.0, 0.0, 0.0, 0.08), alpha), 0.5, 14.0);
}

fn draw_stepper(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(se) = rt.wave2.stepper_ext.get(&view).cloned() else {
        return;
    };
    let tint = se.tint_color.unwrap_or_else(|| rt.effective_tint(view));
    let rect = CGRect::new(abs.x(), abs.y() + (abs.height() - 32.0) / 2.0, abs.width().min(94.0), 32.0);
    fill_rect(ctx, rect, with_alpha(CGColor::new(0.47, 0.47, 0.50, 0.12), alpha), 8.0);
    ctx.set_fill_color(with_alpha(CGColor::new(0.78, 0.78, 0.80, 1.0), alpha));
    ctx.fill_rect(CGRect::new(rect.x() + rect.width() / 2.0 - 0.25, rect.y() + 6.0, 0.5, rect.height() - 12.0));
    let font = CGFont::styled(".SFUI-Regular", 20.0, 0.0, false, false, false);
    let minus_color = if se.value <= se.min && !se.wraps {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    } else {
        tint
    };
    let plus_color = if se.value >= se.max && !se.wraps {
        CGColor::new(0.78, 0.78, 0.80, 1.0)
    } else {
        tint
    };
    let y = rect.y() + (rect.height() - font.line_height()) / 2.0;
    let mw = font.measure_text("\u{2212}");
    ctx.draw_text("\u{2212}", coregraphics::CGPoint::new(rect.x() + rect.width() / 4.0 - mw / 2.0, y), &font, with_alpha(minus_color, alpha));
    let pw = font.measure_text("+");
    ctx.draw_text("+", coregraphics::CGPoint::new(rect.x() + rect.width() * 3.0 / 4.0 - pw / 2.0, y), &font, with_alpha(plus_color, alpha));
}

fn draw_progress(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(pe) = rt.wave2.progress_ext.get(&view).cloned() else {
        return;
    };
    let track = CGRect::new(abs.x(), abs.y() + (abs.height() - 4.0) / 2.0, abs.width(), 4.0);
    fill_rect(ctx, track, with_alpha(pe.track_tint.unwrap_or(CGColor::new(0.90, 0.90, 0.92, 1.0)), alpha), 2.0);
    let filled = CGRect::new(track.x(), track.y(), track.width() * pe.progress.clamp(0.0, 1.0), 4.0);
    fill_rect(ctx, filled, with_alpha(pe.progress_tint.unwrap_or_else(|| rt.effective_tint(view)), alpha), 2.0);
}

fn draw_indicator(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(ie) = rt.wave2.indicator_ext.get(&view).cloned() else {
        return;
    };
    if !ie.animating && ie.hides_when_stopped {
        return;
    }
    let size = if ie.style == 101 || ie.style == 0 { 37.0 } else { 20.0 };
    let center = abs.center();
    let color = ie.color.unwrap_or(CGColor::new(0.56, 0.56, 0.58, 1.0));
    let spokes = 12usize;
    let phase = if ie.animating {
        ((rt.wave2.clock_ms / 100) % spokes as u64) as usize
    } else {
        0
    };
    let spoke_w = if size > 30.0 { 3.5 } else { 2.5 };
    let inner = size * 0.28;
    let outer = size * 0.5;
    for i in 0..spokes {
        let angle = (i as f32) * std::f32::consts::TAU / spokes as f32;
        let fade = 1.0 - ((i + spokes - phase) % spokes) as f32 / spokes as f32 * 0.85;
        let x1 = center.x + angle.cos() * inner;
        let y1 = center.y + angle.sin() * inner;
        let x2 = center.x + angle.cos() * outer;
        let y2 = center.y + angle.sin() * outer;
        ctx.set_stroke_color(with_alpha(color, alpha * fade));
        ctx.set_line_width(spoke_w);
        ctx.stroke_line(coregraphics::CGPoint::new(x1, y1), coregraphics::CGPoint::new(x2, y2));
    }
}

fn draw_page_control(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(pe) = rt.wave2.page_ext.get(&view).cloned() else {
        return;
    };
    let pages = pe.number_of_pages.max(0) as usize;
    if pages == 0 || (pages == 1 && pe.hides_for_single) {
        return;
    }
    let dot = 7.0;
    let spacing = 16.0;
    let total = pages as f32 * spacing;
    let mut x = abs.x() + (abs.width() - total) / 2.0 + (spacing - dot) / 2.0;
    let y = abs.y() + (abs.height() - dot) / 2.0;
    for i in 0..pages {
        let color = if i as i64 == pe.current_page {
            pe.current_tint.unwrap_or(CGColor::white())
        } else {
            pe.page_tint.unwrap_or(CGColor::new(1.0, 1.0, 1.0, 0.3))
        };
        fill_rect(ctx, CGRect::new(x, y, dot, dot), with_alpha(color, alpha), dot / 2.0);
        x += spacing;
    }
}

fn draw_visual_effect(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(effect_view) = rt.visual_effect_views.get(&view) else {
        return;
    };
    let Some(effect) = &effect_view.effect else {
        return;
    };
    let (radius, tint) = match effect {
        UIVisualEffect::Blur(blur) => (blur.style.radius(), None),
        UIVisualEffect::Vibrancy(vibrancy) => (vibrancy.blur_effect.style.radius(), None),
    };
    blur_region(ctx, abs, radius as i32);
    // Material tint over the blur.
    let dark = rt.effective_traits(view).style == 2;
    let material = tint.unwrap_or(if dark {
        CGColor::new(0.11, 0.11, 0.12, 0.35)
    } else {
        CGColor::new(1.0, 1.0, 1.0, 0.35)
    });
    fill_rect(ctx, abs, with_alpha(material, alpha), 0.0);
}

/// Separable box blur over a region of the context.
fn blur_region(ctx: &mut CGContext, rect: CGRect, radius: i32) {
    if radius <= 0 {
        return;
    }
    let x0 = (rect.x().floor() as i32).max(0);
    let y0 = (rect.y().floor() as i32).max(0);
    let x1 = (rect.max_x().ceil() as i32).min(ctx.width as i32);
    let y1 = (rect.max_y().ceil() as i32).min(ctx.height as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let w = (x1 - x0) as usize;
    let h = (y1 - y0) as usize;
    let mut pixels: Vec<[f32; 4]> = Vec::with_capacity(w * h);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = ctx.pixel(x as usize, y as usize).unwrap_or([0, 0, 0, 255]);
            pixels.push([p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32]);
        }
    }
    let r = radius as usize;
    // Horizontal pass.
    let mut tmp = pixels.clone();
    for y in 0..h {
        let mut sum = [0.0f32; 4];
        for x in 0..w {
            let add = pixels[y * w + x.min(w - 1)];
            for c in 0..4 {
                sum[c] += add[c];
            }
            if x >= r * 2 + 1 {
                let sub = pixels[y * w + (x - r * 2 - 1)];
                for c in 0..4 {
                    sum[c] -= sub[c];
                }
            }
            let count = ((x + 1).min(r * 2 + 1)) as f32;
            let out_x = x.saturating_sub(r);
            for c in 0..4 {
                tmp[y * w + out_x][c] = sum[c] / count;
            }
        }
    }
    // Vertical pass.
    let mut out = tmp.clone();
    for x in 0..w {
        let mut sum = [0.0f32; 4];
        for y in 0..h {
            let add = tmp[y * w + x];
            for c in 0..4 {
                sum[c] += add[c];
            }
            if y >= r * 2 + 1 {
                let sub = tmp[(y - r * 2 - 1) * w + x];
                for c in 0..4 {
                    sum[c] -= sub[c];
                }
            }
            let count = ((y + 1).min(r * 2 + 1)) as f32;
            let out_y = y.saturating_sub(r);
            for c in 0..4 {
                out[out_y * w + x][c] = sum[c] / count;
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            let p = out[y * w + x];
            ctx.set_pixel(
                (x0 as usize) + x,
                (y0 as usize) + y,
                CGColor::new(p[0] / 255.0, p[1] / 255.0, p[2] / 255.0, p[3] / 255.0),
            );
        }
    }
}

fn draw_refresh(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(re) = rt.wave2.refresh_ext.get(&view).cloned() else {
        return;
    };
    let center = abs.center();
    // Spinner.
    let spokes = 12usize;
    let phase = if re.refreshing {
        ((rt.wave2.clock_ms / 100) % spokes as u64) as usize
    } else {
        0
    };
    let color = re.tint_color.unwrap_or(CGColor::new(0.56, 0.56, 0.58, 1.0));
    for i in 0..spokes {
        let angle = (i as f32) * std::f32::consts::TAU / spokes as f32;
        let fade = 1.0 - ((i + spokes - phase) % spokes) as f32 / spokes as f32 * 0.85;
        let x1 = center.x + angle.cos() * 6.0;
        let y1 = center.y + angle.sin() * 6.0;
        let x2 = center.x + angle.cos() * 11.0;
        let y2 = center.y + angle.sin() * 11.0;
        ctx.set_stroke_color(with_alpha(color, alpha * fade));
        ctx.set_line_width(2.5);
        ctx.stroke_line(coregraphics::CGPoint::new(x1, y1), coregraphics::CGPoint::new(x2, y2));
    }
    if let Some(runs) = &re.attributed_title {
        if !runs.is_empty() {
            let rect = CGRect::new(abs.x(), center.y + 14.0, abs.width(), 20.0);
            draw_attributed(rt, runs, ctx, rect, 1, alpha);
        }
    }
}

fn draw_scroll_indicators(rt: &UIKitRuntime, view: ViewId, ctx: &mut CGContext, abs: CGRect, alpha: f32) {
    let Some(scroll) = rt.scroll_views.get(&view) else {
        return;
    };
    let Some(se) = rt.wave2.scroll_ext.get(&view).cloned() else {
        return;
    };
    let color = CGColor::new(0.0, 0.0, 0.0, 0.3);
    if se.shows_vertical && scroll.content_size.height > abs.height() {
        let viewport = abs.height();
        let content = scroll.content_size.height;
        let thumb_h = (viewport * viewport / content).max(30.0);
        let max_offset = (content - viewport).max(1.0);
        let fraction = (scroll.content_offset.y / max_offset).clamp(0.0, 1.0);
        let y = abs.y() + 3.0 + fraction * (viewport - thumb_h - 6.0).max(0.0);
        fill_rect(ctx, CGRect::new(abs.max_x() - 6.0, y, 3.0, thumb_h), with_alpha(color, alpha), 1.5);
    }
    if se.shows_horizontal && scroll.content_size.width > abs.width() {
        let viewport = abs.width();
        let content = scroll.content_size.width;
        let thumb_w = (viewport * viewport / content).max(30.0);
        let max_offset = (content - viewport).max(1.0);
        let fraction = (scroll.content_offset.x / max_offset).clamp(0.0, 1.0);
        let x = abs.x() + 3.0 + fraction * (viewport - thumb_w - 6.0).max(0.0);
        fill_rect(ctx, CGRect::new(x, abs.max_y() - 6.0, thumb_w, 3.0), with_alpha(color, alpha), 1.5);
    }
}
