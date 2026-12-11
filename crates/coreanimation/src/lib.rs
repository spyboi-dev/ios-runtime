//! CoreAnimation-compatible layers, transactions, and basic
//! animations. Milestone 6. Values are computed in Rust; no GPU
//! compositing happens here.

use coregraphics::{CGColor, CGImage, CGPath, CGPoint, CGRect, CGSize};
use std::collections::HashMap;
use std::fmt;

pub mod animation_identity;
pub mod drag_gesture;
pub mod shadow_layout;
pub mod display_link;
pub mod emitter;
pub mod gradient;
pub mod group;
pub mod keyframe;
pub mod metal_layer;
pub mod replicator;
pub mod round2;
pub mod round3;
pub mod round4;
pub mod round5;
pub mod round6;
pub mod round7;
pub mod round8;
pub mod round9;
pub mod round10;
pub mod round11;
pub mod round12;
pub mod round13;
pub mod round14;
pub mod round15;
pub mod round16;
pub mod scroll;
pub mod shape;
pub mod spring;
pub mod text;
pub mod tiled;
pub mod transition;

pub use animation_identity::{
    pair_rebuild, snapshot_old_values, AnimatableValues, AnimationEngine, AnimationSpec,
    IdentityKey, PairedAnimation, PairingResult, StructuralPath, ViewNode,
};
pub use display_link::CADisplayLink;
pub use drag_gesture::{DragStep, DragTracker};
pub use shadow_layout::{
    damage_rect, effective_shadow_rect, layout_bounds, layout_layers_row, layout_row,
    layout_size, render_layer_shadow, shadow_rect, tree_damage_rect, visible_damage_rect,
    AncestorClip, SHADOW_SIGMA_SUPPORT,
};
pub use emitter::{CAEmitterCell, CAEmitterLayer, Particle};
pub use gradient::{CAGradientLayer, GradientType};
pub use group::{CAAnimationGroup, GroupAnimation};
pub use keyframe::{CAKeyframeAnimation, KeyframeCalculationMode, TimingFunction};
pub use metal_layer::CAMetalLayer;
pub use replicator::CAReplicatorLayer;
pub use round2::{
    AnimationTimeline, EmitterBurst, GradientAnimator, GroupSequencer, InteractiveTransition,
    KeyframePlayer, MetalPresenter, ReplicatorAnimator, ScrollPager, SpringSequence, TileCache,
};
pub use scroll::{CAScrollLayer, ScrollMode};
pub use shape::{CAShapeLayer, FillRule, LineCap, LineJoin};
pub use spring::CASpringAnimation;
pub use text::{CATextLayer, TextAlignment};
pub use tiled::CATiledLayer;
pub use transition::{CATransition, TransitionSubtype, TransitionType};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LayerId(pub u32);

#[derive(Debug)]
pub enum AnimationError {
    UnknownKeyPath(String),
    InvalidDuration(f64),
}

impl fmt::Display for AnimationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKeyPath(k) => write!(f, "unknown animation key path {k}"),
            Self::InvalidDuration(d) => write!(f, "invalid animation duration {d}"),
        }
    }
}

impl std::error::Error for AnimationError {}

pub fn identity_transform() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

pub fn translation_transform(x: f32, y: f32) -> [f32; 16] {
    let mut t = identity_transform();
    t[12] = x;
    t[13] = y;
    t
}

pub fn scale_transform(sx: f32, sy: f32) -> [f32; 16] {
    let mut t = identity_transform();
    t[0] = sx;
    t[5] = sy;
    t
}

/// How a layer's contents are sampled when drawn smaller or
/// larger than their pixel size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerFilter {
    Linear,
    Nearest,
    Trilinear,
}

/// Render spec for a shape layer (CAShapeLayer): a path
/// plus fill and stroke paint, drawn inside the layer
/// bounds.
#[derive(Debug, Clone)]
pub struct LayerShape {
    pub path: Option<CGPath>,
    pub fill_color: Option<CGColor>,
    pub stroke_color: Option<CGColor>,
    pub line_width: f32,
    pub fill_rule: FillRule,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
    pub dash_pattern: Vec<f32>,
    pub dash_phase: f32,
    pub stroke_start: f32,
    pub stroke_end: f32,
}

impl Default for LayerShape {
    fn default() -> Self {
        Self {
            path: None,
            fill_color: None,
            stroke_color: None,
            line_width: 1.0,
            fill_rule: FillRule::NonZero,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            dash_pattern: Vec::new(),
            dash_phase: 0.0,
            stroke_start: 0.0,
            stroke_end: 1.0,
        }
    }
}

/// Render spec for a text layer (CATextLayer).
#[derive(Debug, Clone)]
pub struct LayerText {
    pub string: String,
    pub font_name: String,
    pub font_size: f32,
    pub color: CGColor,
    pub alignment: TextAlignment,
    pub wrapped: bool,
}

impl Default for LayerText {
    fn default() -> Self {
        Self {
            string: String::new(),
            font_name: String::new(),
            font_size: 36.0,
            color: CGColor::black(),
            alignment: TextAlignment::Natural,
            wrapped: false,
        }
    }
}

/// A layer in the layer tree. Sublayers are owned children.
#[derive(Debug, Clone)]
pub struct CALayer {
    pub id: LayerId,
    pub name: String,
    pub frame: CGRect,
    /// The bounds origin: sublayer coordinates are offset
    /// by this point (bounds size equals frame size).
    pub bounds_origin: CGPoint,
    /// The anchor point's position in superlayer space.
    pub position: CGPoint,
    /// The point inside the layer that `position` pins, in
    /// unit coordinates. Default (0.5, 0.5).
    pub anchor_point: CGPoint,
    /// Stacking order among siblings; higher draws later.
    pub z_position: f32,
    pub background_color: Option<CGColor>,
    pub corner_radius: f32,
    /// Which corners `corner_radius` rounds: bit 0
    /// minX/minY, 1 maxX/minY, 2 minX/maxY, 3 maxX/maxY.
    pub masked_corners: u32,
    pub opacity: f32,
    pub hidden: bool,
    pub sublayers: Vec<CALayer>,
    pub transform: [f32; 16],
    pub contents: Option<CGImage>,
    /// Gradient paint for CAGradientLayer layers.
    pub gradient: Option<CAGradientLayer>,
    /// Shape paint for CAShapeLayer layers.
    pub shape: Option<LayerShape>,
    /// Text paint for CATextLayer layers.
    pub text: Option<LayerText>,
    /// An explicit shadow outline; when set the shadow
    /// follows this path instead of the layer rect.
    pub shadow_path: Option<CGPath>,
    /// The id of the layer this one is a sublayer of, if any.
    pub parent_id: Option<LayerId>,
    pub border_width: f32,
    pub border_color: Option<CGColor>,
    pub shadow_opacity: f32,
    pub shadow_radius: f32,
    pub shadow_offset: CGSize,
    pub shadow_color: Option<CGColor>,
    pub masks_to_bounds: bool,
    /// Pixels per point for the contents image.
    pub contents_scale: f32,
    /// How the contents fill the bounds: "resize", "resizeAspect",
    /// "resizeAspectFill", "center", "top", "bottom", "left",
    /// "right", "topLeft", "topRight", "bottomLeft",
    /// "bottomRight", or "redraw".
    pub contents_gravity: String,
    /// The sub-rectangle of the contents shown, in unit coords.
    pub contents_rect: CGRect,
    /// The stretchable center of the contents, in unit coords.
    pub contents_center: CGRect,
    pub minification_filter: LayerFilter,
    pub magnification_filter: LayerFilter,
    pub minification_filter_bias: f32,
    pub should_rasterize: bool,
    pub rasterization_scale: f32,
    pub draws_asynchronously: bool,
    pub needs_display_on_bounds_change: bool,
    /// Which edges get antialiasing: bit 0 left, 1 right, 2
    /// bottom, 3 top.
    pub edge_antialiasing_mask: u32,
    pub allows_edge_antialiasing: bool,
    pub allows_group_opacity: bool,
    /// The compositing filter name, e.g. "multiplyBlendMode".
    pub compositing_filter: Option<String>,
    /// Filter names applied to the layer's contents.
    pub filters: Vec<String>,
    /// Filter names applied to the backdrop behind the layer.
    pub background_filters: Vec<String>,
    /// Action names by animation key, e.g. "onOrderIn".
    pub actions: HashMap<String, String>,
    /// The mask layer: only the mask's opaque pixels show.
    pub mask: Option<Box<CALayer>>,
}

impl CALayer {
    pub fn new(id: LayerId, name: &str, frame: CGRect) -> Self {
        Self {
            id,
            name: name.to_string(),
            frame,
            bounds_origin: CGPoint::new(0.0, 0.0),
            position: CGPoint::new(
                frame.x() + frame.width() / 2.0,
                frame.y() + frame.height() / 2.0,
            ),
            anchor_point: CGPoint::new(0.5, 0.5),
            z_position: 0.0,
            background_color: None,
            corner_radius: 0.0,
            masked_corners: 0xF,
            opacity: 1.0,
            hidden: false,
            sublayers: Vec::new(),
            transform: identity_transform(),
            contents: None,
            gradient: None,
            shape: None,
            text: None,
            shadow_path: None,
            parent_id: None,
            border_width: 0.0,
            border_color: None,
            shadow_opacity: 0.0,
            shadow_radius: 0.0,
            shadow_offset: CGSize::new(0.0, -3.0),
            shadow_color: None,
            masks_to_bounds: false,
            contents_scale: 1.0,
            contents_gravity: "resize".to_string(),
            contents_rect: CGRect::new(0.0, 0.0, 1.0, 1.0),
            contents_center: CGRect::new(0.5, 0.5, 0.0, 0.0),
            minification_filter: LayerFilter::Linear,
            magnification_filter: LayerFilter::Linear,
            minification_filter_bias: 0.0,
            should_rasterize: false,
            rasterization_scale: 1.0,
            draws_asynchronously: false,
            needs_display_on_bounds_change: false,
            edge_antialiasing_mask: 0,
            allows_edge_antialiasing: false,
            allows_group_opacity: true,
            compositing_filter: None,
            filters: Vec::new(),
            background_filters: Vec::new(),
            actions: HashMap::new(),
            mask: None,
        }
    }

    /// Set the frame, keeping `position` at the anchor
    /// point of the new frame.
    pub fn set_frame_geometry(&mut self, frame: CGRect) {
        self.frame = frame;
        self.position = CGPoint::new(
            frame.x() + self.anchor_point.x * frame.width(),
            frame.y() + self.anchor_point.y * frame.height(),
        );
    }

    /// Set the bounds: the origin shifts sublayer
    /// coordinates, the size resizes the frame about the
    /// anchor point.
    pub fn set_bounds(&mut self, bounds: CGRect) {
        self.bounds_origin = bounds.origin;
        self.frame = CGRect::new(
            self.position.x - self.anchor_point.x * bounds.width(),
            self.position.y - self.anchor_point.y * bounds.height(),
            bounds.width(),
            bounds.height(),
        );
    }

    /// Set position and anchor point together, moving the
    /// frame origin so the anchor lands on the position.
    pub fn set_position_anchor(&mut self, position: CGPoint, anchor: CGPoint) {
        self.position = position;
        self.anchor_point = anchor;
        self.frame = CGRect::new(
            position.x - anchor.x * self.frame.width(),
            position.y - anchor.y * self.frame.height(),
            self.frame.width(),
            self.frame.height(),
        );
    }

    /// The border width and color. Width clamps to zero or above.
    pub fn set_border(&mut self, width: f32, color: Option<CGColor>) {
        self.border_width = width.max(0.0);
        self.border_color = color;
    }

    /// Shadow opacity clamps to [0, 1]; radius clamps to zero or
    /// above.
    pub fn set_shadow(
        &mut self,
        opacity: f32,
        radius: f32,
        offset: CGSize,
        color: Option<CGColor>,
    ) {
        self.shadow_opacity = opacity.clamp(0.0, 1.0);
        self.shadow_radius = radius.max(0.0);
        self.shadow_offset = offset;
        self.shadow_color = color;
    }

    /// The contents scale must be positive; a non-positive value
    /// is rejected.
    pub fn set_contents_scale(&mut self, scale: f32) -> Result<(), AnimationError> {
        if !(scale > 0.0) {
            return Err(AnimationError::InvalidDuration(scale as f64));
        }
        self.contents_scale = scale;
        Ok(())
    }

    /// The id of the layer this one is a sublayer of.
    pub fn superlayer_id(&self) -> Option<LayerId> {
        self.parent_id
    }

    /// The presentation layer: a copy carrying the current
    /// animated values. Here there is no in-flight animation, so
    /// it is a copy of the model layer.
    pub fn presentation_layer(&self) -> CALayer {
        self.clone()
    }

    /// The model layer: a copy of the layer's own values.
    pub fn model_layer(&self) -> CALayer {
        self.clone()
    }

    /// Install a mask layer. The mask is owned by this layer.
    pub fn set_mask(&mut self, mask: Option<CALayer>) {
        self.mask = mask.map(Box::new);
    }

    /// Register an action name for an animation key.
    pub fn set_action(&mut self, key: &str, action: &str) {
        self.actions.insert(key.to_string(), action.to_string());
    }

    /// The action registered for `key`, if any.
    pub fn action_for_key(&self, key: &str) -> Option<&str> {
        self.actions.get(key).map(String::as_str)
    }

    pub fn bounds(&self) -> CGRect {
        CGRect::new(0.0, 0.0, self.frame.width(), self.frame.height())
    }

    pub fn set_opacity(&mut self, opacity: f32) {
        self.opacity = opacity.clamp(0.0, 1.0);
    }

    pub fn add_sublayer(&mut self, mut layer: CALayer) {
        layer.parent_id = Some(self.id);
        if let Some(existing) = self.sublayers.iter_mut().find(|l| l.id == layer.id) {
            *existing = layer;
        } else {
            self.sublayers.push(layer);
        }
    }

    pub fn remove_sublayer(&mut self, id: LayerId) -> bool {
        let before = self.sublayers.len();
        self.sublayers.retain(|l| l.id != id);
        self.sublayers.len() != before
    }

    pub fn sublayer_count(&self) -> usize {
        self.sublayers.len()
    }

    pub fn find(&self, id: LayerId) -> Option<&CALayer> {
        if self.id == id {
            return Some(self);
        }
        for child in &self.sublayers {
            if let Some(found) = child.find(id) {
                return Some(found);
            }
        }
        None
    }

    pub fn find_mut(&mut self, id: LayerId) -> Option<&mut CALayer> {
        if self.id == id {
            return Some(self);
        }
        for child in &mut self.sublayers {
            if let Some(found) = child.find_mut(id) {
                return Some(found);
            }
        }
        None
    }

    pub fn apply_animation(&mut self, animation: &CABasicAnimation, progress: f64) {
        let value = animation.value_at(progress);
        match animation.key_path.as_str() {
            "opacity" => self.set_opacity(value as f32),
            "cornerRadius" => self.corner_radius = value as f32,
            _ => {}
        }
    }
}

/// A linear interpolation between two values over a duration.
#[derive(Debug, Clone)]
pub struct CABasicAnimation {
    pub key_path: String,
    pub from_value: f64,
    pub to_value: f64,
    pub duration: f64,
}

impl CABasicAnimation {
    pub fn new(
        key_path: &str,
        from_value: f64,
        to_value: f64,
        duration: f64,
    ) -> Result<Self, AnimationError> {
        if !(duration > 0.0) {
            return Err(AnimationError::InvalidDuration(duration));
        }
        match key_path {
            "opacity" | "cornerRadius" => Ok(Self {
                key_path: key_path.to_string(),
                from_value,
                to_value,
                duration,
            }),
            other => Err(AnimationError::UnknownKeyPath(other.to_string())),
        }
    }

    /// Value at normalized progress `t` in [0, 1], clamped.
    pub fn value_at(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        self.from_value + (self.to_value - self.from_value) * t
    }
}

/// A transaction groups animations and applies them on commit.
#[derive(Debug, Default)]
pub struct CATransaction {
    pub duration: f64,
    pub animations: Vec<CABasicAnimation>,
    pub committed: bool,
}

impl CATransaction {
    pub fn begin(duration: f64) -> Self {
        Self {
            duration,
            animations: Vec::new(),
            committed: false,
        }
    }

    pub fn add_animation(&mut self, animation: CABasicAnimation) {
        self.animations.push(animation);
    }

    /// Commit applies every animation at its end value.
    pub fn commit(&mut self, layer: &mut CALayer) -> usize {
        let count = self.animations.len();
        for animation in &self.animations {
            layer.apply_animation(animation, 1.0);
        }
        self.committed = true;
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use coregraphics::CGPoint;

    fn rect() -> CGRect {
        CGRect::new(0.0, 0.0, 100.0, 50.0)
    }

    #[test]
    fn layer_tree_add_find_remove() {
        let mut root = CALayer::new(LayerId(1), "root", rect());
        let child = CALayer::new(LayerId(2), "child", CGRect::new(10.0, 10.0, 20.0, 20.0));
        root.add_sublayer(child);
        assert_eq!(root.sublayer_count(), 1);
        assert_eq!(root.find(LayerId(2)).unwrap().name, "child");
        assert_eq!(root.find(LayerId(2)).unwrap().bounds().width(), 20.0);
        assert!(root.remove_sublayer(LayerId(2)));
        assert_eq!(root.sublayer_count(), 0);
        assert!(!root.remove_sublayer(LayerId(2)));
    }

    #[test]
    fn opacity_is_clamped() {
        let mut layer = CALayer::new(LayerId(1), "root", rect());
        layer.set_opacity(2.0);
        assert_eq!(layer.opacity, 1.0);
        layer.set_opacity(-1.0);
        assert_eq!(layer.opacity, 0.0);
    }

    #[test]
    fn animation_interpolates_at_quarters() {
        let anim = CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap();
        assert_eq!(anim.value_at(0.0), 0.0);
        assert_eq!(anim.value_at(0.5), 0.5);
        assert_eq!(anim.value_at(1.0), 1.0);
        assert_eq!(anim.value_at(2.0), 1.0);
        assert_eq!(anim.value_at(-1.0), 0.0);
        assert!(CABasicAnimation::new("opacity", 0.0, 1.0, 0.0).is_err());
        assert!(CABasicAnimation::new("bogus", 0.0, 1.0, 0.25).is_err());
    }

    #[test]
    fn transaction_commit_applies_end_value() {
        let mut layer = CALayer::new(LayerId(1), "root", rect());
        layer.set_opacity(0.0);
        let mut tx = CATransaction::begin(0.25);
        tx.add_animation(CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap());
        tx.add_animation(CABasicAnimation::new("cornerRadius", 0.0, 8.0, 0.25).unwrap());
        assert_eq!(tx.commit(&mut layer), 2);
        assert!(tx.committed);
        assert_eq!(layer.opacity, 1.0);
        assert_eq!(layer.corner_radius, 8.0);
    }

    #[test]
    fn apply_at_half_progress() {
        let mut layer = CALayer::new(LayerId(1), "root", rect());
        layer.set_opacity(0.0);
        let anim = CABasicAnimation::new("opacity", 0.0, 1.0, 0.25).unwrap();
        layer.apply_animation(&anim, 0.5);
        assert_eq!(layer.opacity, 0.5);
    }

    #[test]
    fn layer_round_2_properties_have_real_defaults() {
        let mut root = CALayer::new(LayerId(1), "root", rect());
        assert_eq!(root.border_width, 0.0);
        assert_eq!(root.shadow_opacity, 0.0);
        assert_eq!(root.shadow_offset, CGSize::new(0.0, -3.0));
        assert!(!root.masks_to_bounds);
        assert_eq!(root.contents_scale, 1.0);
        assert_eq!(root.contents_gravity, "resize");
        assert_eq!(root.contents_rect, CGRect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(root.minification_filter, LayerFilter::Linear);
        assert!(root.allows_group_opacity);
        assert!(root.superlayer_id().is_none());
        assert!(root.presentation_layer().id == root.id);
        assert!(root.model_layer().id == root.id);

        root.set_border(2.0, Some(CGColor::red()));
        assert_eq!(root.border_width, 2.0);
        root.set_border(-1.0, None);
        assert_eq!(root.border_width, 0.0);
        root.set_shadow(1.5, -2.0, CGSize::new(1.0, 1.0), Some(CGColor::black()));
        assert_eq!(root.shadow_opacity, 1.0);
        assert_eq!(root.shadow_radius, 0.0);
        assert!(root.set_contents_scale(2.0).is_ok());
        assert_eq!(root.contents_scale, 2.0);
        assert!(root.set_contents_scale(0.0).is_err());
        assert_eq!(root.contents_scale, 2.0);

        let child = CALayer::new(LayerId(2), "child", CGRect::new(0.0, 0.0, 10.0, 10.0));
        root.add_sublayer(child);
        assert_eq!(root.find(LayerId(2)).unwrap().superlayer_id(), Some(LayerId(1)));

        root.set_action("onOrderIn", "fadeIn");
        assert_eq!(root.action_for_key("onOrderIn"), Some("fadeIn"));
        assert_eq!(root.action_for_key("onOrderOut"), None);
        root.filters.push("blur".to_string());
        root.compositing_filter = Some("multiplyBlendMode".to_string());
        let mask = CALayer::new(LayerId(3), "mask", rect());
        root.set_mask(Some(mask));
        assert_eq!(root.mask.as_ref().unwrap().id, LayerId(3));
        root.set_mask(None);
        assert!(root.mask.is_none());
    }

    #[test]
    fn transforms_are_identity_by_default() {
        let layer = CALayer::new(LayerId(1), "root", rect());
        assert_eq!(layer.transform, identity_transform());
        let t = translation_transform(3.0, 4.0);
        assert_eq!(t[12], 3.0);
        assert_eq!(t[13], 4.0);
        let s = scale_transform(2.0, 3.0);
        assert_eq!(s[0], 2.0);
        assert_eq!(s[5], 3.0);
        let _ = CGPoint::new(0.0, 0.0);
    }
}
