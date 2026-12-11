//! Shadow layout semantics (SwiftOpenUI #395 / PR #397).
//!
//! A shadow never changes layout. Making room for a shadow
//! in layout (margins of 2 x radius plus offset per side)
//! grows the shadowed view and moves its neighbors; the
//! correct model keeps layout bounds shadow-free and lets
//! the shadow draw past the bounds, clipped only where an
//! ancestor clips (masksToBounds, a mask, or a scroll
//! viewport). The shadow does join damage: invalidating a
//! shadowed layer must repaint the halo, so the damage
//! rect covers the frame plus the shadow's 3-sigma support
//! (the Gaussian shadow in `fill_rect_with_shadow` uses
//! sigma = radius with kernel support out to 3 sigma).

use coregraphics::{CGColor, CGContext, CGPoint, CGRect, CGSize};

use crate::CALayer;

/// Gaussian shadow support in sigmas: pixels beyond
/// `SHADOW_SIGMA_SUPPORT * radius` from the shadow rect
/// stay untouched, so damage needs exactly this much room.
pub const SHADOW_SIGMA_SUPPORT: f32 = 3.0;

/// The rect layout sees: the layer frame. Shadow radius
/// and offset contribute nothing, so a shadowed layer
/// measures exactly like its unshadowed twin.
pub fn layout_bounds(layer: &CALayer) -> CGRect {
    layer.frame
}

/// The size layout sees (see [`layout_bounds`]).
pub fn layout_size(layer: &CALayer) -> CGSize {
    CGSize::new(layer.frame.width(), layer.frame.height())
}

/// Union of two rects.
pub fn union_rect(a: CGRect, b: CGRect) -> CGRect {
    let x = a.x().min(b.x());
    let y = a.y().min(b.y());
    let max_x = a.max_x().max(b.max_x());
    let max_y = a.max_y().max(b.max_y());
    CGRect::new(x, y, max_x - x, max_y - y)
}

/// Intersection of two rects, or `None` when empty.
pub fn intersect_rect(a: CGRect, b: CGRect) -> Option<CGRect> {
    let x = a.x().max(b.x());
    let y = a.y().max(b.y());
    let max_x = a.max_x().min(b.max_x());
    let max_y = a.max_y().min(b.max_y());
    if max_x <= x || max_y <= y {
        None
    } else {
        Some(CGRect::new(x, y, max_x - x, max_y - y))
    }
}

/// The full shadow footprint: the frame shifted by the
/// shadow offset and expanded by the 3-sigma support on
/// every side. `None` when the layer casts no shadow
/// (opacity zero). Rect-based: an explicit `shadow_path`
/// still damages by this rect, which covers the path's
/// shadow for paths inside the frame.
pub fn shadow_rect(layer: &CALayer) -> Option<CGRect> {
    if layer.shadow_opacity <= 0.0 {
        return None;
    }
    let room = SHADOW_SIGMA_SUPPORT * layer.shadow_radius.max(0.0);
    Some(CGRect::new(
        layer.frame.x() + layer.shadow_offset.width - room,
        layer.frame.y() + layer.shadow_offset.height - room,
        layer.frame.width() + 2.0 * room,
        layer.frame.height() + 2.0 * room,
    ))
}

/// Damage for one layer in its parent's space: the frame
/// unioned with the shadow footprint. Layout ignores the
/// shadow; invalidation must not, or a moved shadow leaves
/// halo pixels behind.
pub fn damage_rect(layer: &CALayer) -> CGRect {
    match shadow_rect(layer) {
        Some(shadow) => union_rect(layer.frame, shadow),
        None => layer.frame,
    }
}

/// One ancestor's clip boundary in the same coordinate
/// space as the layer frame it constrains.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AncestorClip {
    pub bounds: CGRect,
    pub clips: bool,
}

impl AncestorClip {
    /// A clipping ancestor: its bounds cut descendant
    /// shadows (masksToBounds, a mask, a scroll viewport).
    pub fn clipping(bounds: CGRect) -> Self {
        Self {
            bounds,
            clips: true,
        }
    }

    /// A non-clipping ancestor: shadows overflow past it.
    pub fn open(bounds: CGRect) -> Self {
        Self {
            bounds,
            clips: false,
        }
    }

    /// Boundary from a layer: masksToBounds or a mask
    /// clips; anything else lets the shadow overflow.
    pub fn from_layer(layer: &CALayer) -> Self {
        Self {
            bounds: layer.frame,
            clips: layer.masks_to_bounds || layer.mask.is_some(),
        }
    }

    /// A scroll viewport always clips its content.
    pub fn scroll_viewport(bounds: CGRect) -> Self {
        Self::clipping(bounds)
    }
}

/// The shadow footprint after ancestor clipping: each
/// clipping ancestor cuts the shadow at its bounds, open
/// ancestors leave it whole. `None` when nothing of the
/// shadow survives (or the layer casts none).
pub fn effective_shadow_rect(layer: &CALayer, ancestors: &[AncestorClip]) -> Option<CGRect> {
    let mut rect = shadow_rect(layer)?;
    for ancestor in ancestors {
        if ancestor.clips {
            rect = intersect_rect(rect, ancestor.bounds)?;
        }
    }
    Some(rect)
}

/// Visible damage: [`damage_rect`] cut by every clipping
/// ancestor. This is the rect a repaint must cover.
pub fn visible_damage_rect(layer: &CALayer, ancestors: &[AncestorClip]) -> Option<CGRect> {
    let mut rect = damage_rect(layer);
    for ancestor in ancestors {
        if ancestor.clips {
            rect = intersect_rect(rect, ancestor.bounds)?;
        }
    }
    Some(rect)
}

/// Lay out sibling sizes in a row: each sibling takes its
/// layout size, positions advance by size plus spacing.
/// Shadows never enter the computation, so adding a
/// shadow to a sibling moves nobody.
pub fn layout_row(sizes: &[CGSize], origin: CGPoint, spacing: f32) -> Vec<CGRect> {
    let mut frames = Vec::with_capacity(sizes.len());
    let mut x = origin.x;
    for size in sizes {
        frames.push(CGRect::new(x, origin.y, size.width, size.height));
        x += size.width + spacing;
    }
    frames
}

/// Place layers in a row by their layout sizes (see
/// [`layout_row`]), writing each frame back through
/// `set_frame_geometry`. Returns the placed frames.
pub fn layout_layers_row(
    layers: &mut [CALayer],
    origin: CGPoint,
    spacing: f32,
) -> Vec<CGRect> {
    let sizes: Vec<CGSize> = layers.iter().map(layout_size).collect();
    let frames = layout_row(&sizes, origin, spacing);
    for (layer, frame) in layers.iter_mut().zip(frames.iter()) {
        layer.set_frame_geometry(*frame);
    }
    frames
}

/// Damage for a whole layer tree in root space: every
/// layer's damage (frame plus shadow footprint, offset
/// into root space) unioned, with clipping ancestors
/// cutting descendant damage at their bounds.
pub fn tree_damage_rect(root: &CALayer) -> CGRect {
    fn walk(
        layer: &CALayer,
        origin: CGPoint,
        ancestors: &mut Vec<AncestorClip>,
        acc: &mut Option<CGRect>,
    ) {
        let frame = CGRect::new(
            origin.x + layer.frame.x(),
            origin.y + layer.frame.y(),
            layer.frame.width(),
            layer.frame.height(),
        );
        let mut placed = layer.clone();
        placed.frame = frame;
        if let Some(damage) = visible_damage_rect(&placed, ancestors) {
            *acc = Some(match *acc {
                Some(prev) => union_rect(prev, damage),
                None => damage,
            });
        }
        let child_origin = CGPoint::new(
            frame.x() - layer.bounds_origin.x,
            frame.y() - layer.bounds_origin.y,
        );
        ancestors.push(AncestorClip {
            bounds: frame,
            clips: layer.masks_to_bounds || layer.mask.is_some(),
        });
        for child in &layer.sublayers {
            walk(child, child_origin, ancestors, acc);
        }
        ancestors.pop();
    }
    let mut acc = None;
    walk(root, CGPoint::new(0.0, 0.0), &mut Vec::new(), &mut acc);
    acc.unwrap_or(root.frame)
}

/// Render a layer's shadow (and its background fill, when
/// set) into `ctx`, honoring ancestor clipping: clipping
/// ancestors cut the halo at their bounds, open ancestors
/// let it overflow past the layer frame. Returns the
/// effective shadow rect that was painted into, or `None`
/// when the layer casts no visible shadow.
pub fn render_layer_shadow(
    ctx: &mut CGContext,
    layer: &CALayer,
    ancestors: &[AncestorClip],
) -> Option<CGRect> {
    let effective = effective_shadow_rect(layer, ancestors)?;
    let shadow_color = layer
        .shadow_color
        .unwrap_or(CGColor::black())
        .with_alpha(layer.shadow_opacity);
    ctx.save_state();
    for ancestor in ancestors {
        if ancestor.clips {
            ctx.clip_to_user_rect(ancestor.bounds);
        }
    }
    ctx.set_fill_color(layer.background_color.unwrap_or(CGColor::clear()));
    ctx.fill_rect_with_shadow(
        layer.frame,
        (layer.shadow_offset.width, layer.shadow_offset.height),
        layer.shadow_radius,
        shadow_color,
    );
    ctx.restore_state();
    Some(effective)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LayerId;

    fn card(shadow: bool) -> CALayer {
        let mut layer = CALayer::new(LayerId(2), "card", CGRect::new(20.0, 20.0, 40.0, 30.0));
        layer.background_color = Some(CGColor::white());
        if shadow {
            layer.set_shadow(0.5, 4.0, CGSize::new(3.0, 5.0), Some(CGColor::black()));
        }
        layer
    }

    #[test]
    fn shadow_never_changes_layout() {
        assert_eq!(layout_bounds(&card(false)), layout_bounds(&card(true)));
        assert_eq!(layout_size(&card(false)), layout_size(&card(true)));
    }

    #[test]
    fn shadow_rect_has_three_sigma_room() {
        let rect = shadow_rect(&card(true)).unwrap();
        // Frame (20,20,40,30) + offset (3,5) - 12 room.
        assert_eq!(rect, CGRect::new(11.0, 13.0, 64.0, 54.0));
        assert!(shadow_rect(&card(false)).is_none());
    }

    #[test]
    fn damage_includes_shadow_overflow() {
        let damage = damage_rect(&card(true));
        assert_eq!(damage, CGRect::new(11.0, 13.0, 64.0, 54.0));
        assert_eq!(damage_rect(&card(false)), card(false).frame);
    }

    #[test]
    fn clipping_ancestor_cuts_shadow_open_one_does_not() {
        let layer = card(true);
        let clip = AncestorClip::clipping(CGRect::new(0.0, 0.0, 50.0, 100.0));
        let cut = effective_shadow_rect(&layer, &[clip]).unwrap();
        assert_eq!(cut.max_x(), 50.0);
        let open = AncestorClip::open(CGRect::new(0.0, 0.0, 50.0, 100.0));
        assert_eq!(
            effective_shadow_rect(&layer, &[open]).unwrap(),
            shadow_rect(&layer).unwrap()
        );
        let gone = AncestorClip::clipping(CGRect::new(200.0, 200.0, 10.0, 10.0));
        assert!(effective_shadow_rect(&layer, &[gone]).is_none());
    }

    #[test]
    fn row_layout_ignores_shadows() {
        let plain = [CGSize::new(40.0, 30.0), CGSize::new(40.0, 30.0)];
        let frames = layout_row(&plain, CGPoint::new(0.0, 0.0), 8.0);
        assert_eq!(frames[1].x(), 48.0);
        let mut layers = vec![card(true), card(false)];
        let placed = layout_layers_row(&mut layers, CGPoint::new(0.0, 0.0), 8.0);
        assert_eq!(placed[1].x(), 48.0);
        assert_eq!(layers[1].frame.x(), 48.0);
    }

    #[test]
    fn tree_damage_unions_shadow_and_respects_clips() {
        // Card at x=70: its shadow footprint reaches
        // 70 + 3 (offset) + 12 (3 sigma) + 40 = 125, past
        // the root's right edge, so tree damage grows.
        let mut root = CALayer::new(LayerId(1), "root", CGRect::new(0.0, 0.0, 100.0, 100.0));
        let mut child = card(true);
        child.set_frame_geometry(CGRect::new(70.0, 20.0, 40.0, 30.0));
        root.sublayers.push(child);
        let damage = tree_damage_rect(&root);
        assert_eq!(damage.x(), 0.0);
        assert_eq!(damage.max_x(), 125.0);
        // A clipping root cuts the child's shadow damage
        // at its own bounds.
        root.masks_to_bounds = true;
        let clipped = tree_damage_rect(&root);
        assert_eq!(clipped.max_x(), 100.0);
    }
}
