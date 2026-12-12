//! SwiftUI round 16: shader visual effects
//! (`colorEffect` / `distortionEffect` / `layerEffect`
//! over `[[stitchable]]` shader functions).
//!
//! Semantics (OpenSwiftUI #1305, MIT, oracle only):
//! a color effect is `half4(position, color, args...)`,
//! a distortion effect is `float2(position, args...)`
//! returning the source position to sample, bounded by
//! `maxSampleOffset`, and a layer effect is
//! `half4(position, Layer, args...)` where
//! `Layer.sample(position)` is a linearly filtered
//! premultiplied RGBA sample. Color and distortion are
//! layer-effect specializations: they carry the
//! `.colorFilter` / `.distortionFilter` options, the
//! distortion carries its `maxSampleOffset`, and the
//! color effect's offset is zero. A disabled effect
//! passes the source through unchanged. Views backed
//! by UIKit/AppKit cannot be filtered: they log and
//! show a placeholder instead.
//!
//! This module is the host model: stitchable signature
//! classification with typed refusal of unsupported
//! shapes, effect nodes with bounds and damage
//! expansion by `maxSampleOffset`, and a CPU reference
//! evaluation over premultiplied RGBA images. Shader
//! bodies arrive as closures standing in for the
//! stitchable function; no Metal compilation happens
//! here.

use std::fmt;

/// Which visual-effect specialization a stitchable
/// function implements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShaderEffectKind16 {
    Color,
    Distortion,
    Layer,
}

/// A parameter or argument type in a stitchable
/// signature. `Color` and `BoundingRect` are
/// argument-only types (both arrive as `float4`);
/// `Image`, `Data`, `Texture`, `Int`, and `Bool`
/// are recognized so they can be refused typed
/// rather than misclassified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamType16 {
    Float,
    Float2,
    Float3,
    Float4,
    Half,
    Half2,
    Half3,
    Half4,
    Layer,
    Color,
    BoundingRect,
    Image,
    Data,
    Texture,
    Int,
    Bool,
}

impl ParamType16 {
    fn name16(self) -> &'static str {
        match self {
            ParamType16::Float => "float",
            ParamType16::Float2 => "float2",
            ParamType16::Float3 => "float3",
            ParamType16::Float4 => "float4",
            ParamType16::Half => "half",
            ParamType16::Half2 => "half2",
            ParamType16::Half3 => "half3",
            ParamType16::Half4 => "half4",
            ParamType16::Layer => "Layer",
            ParamType16::Color => "color",
            ParamType16::BoundingRect => "boundingRect",
            ParamType16::Image => "image",
            ParamType16::Data => "data",
            ParamType16::Texture => "texture",
            ParamType16::Int => "int",
            ParamType16::Bool => "bool",
        }
    }

    /// Argument types the CPU reference can pass.
    fn is_supported_arg16(self) -> bool {
        matches!(
            self,
            ParamType16::Float
                | ParamType16::Float2
                | ParamType16::Float3
                | ParamType16::Float4
                | ParamType16::Half
                | ParamType16::Half2
                | ParamType16::Half3
                | ParamType16::Half4
                | ParamType16::Color
                | ParamType16::BoundingRect
        )
    }
}

/// A parsed or hand-built stitchable signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature16 {
    pub name: String,
    pub return_type: ParamType16,
    pub params: Vec<ParamType16>,
}

/// Typed refusals for unsupported shader shapes and
/// invalid effect configuration.
#[derive(Debug, Clone, PartialEq)]
pub enum ShaderError16 {
    /// No parameters at all; every effect takes a
    /// `float2` position first.
    EmptyParams { name: String },
    /// First parameter is not `float2` position.
    MissingPosition { name: String, found: ParamType16 },
    /// Return type matches no effect kind.
    WrongReturn { name: String, found: ParamType16 },
    /// Second parameter does not match the kind the
    /// return type implies (color needs `half4`,
    /// layer needs `Layer`, distortion takes neither).
    WrongSecondParam {
        name: String,
        kind: ShaderEffectKind16,
        found: Option<ParamType16>,
    },
    /// An argument type the reference cannot pass.
    UnsupportedArgument {
        name: String,
        index: usize,
        found: ParamType16,
    },
    /// Supplied arguments do not match the signature.
    ArgumentMismatch {
        name: String,
        expected: usize,
        found: usize,
    },
    ArgumentTypeMismatch {
        name: String,
        index: usize,
        expected: ParamType16,
        found: ParamType16,
    },
    /// `maxSampleOffset` must be finite and >= 0.
    InvalidMaxSampleOffset { width: f32, height: f32 },
    /// A color effect's `maxSampleOffset` is zero by
    /// construction; a nonzero one is a shape error.
    ColorOffsetNonZero { width: f32, height: f32 },
    /// Signature text did not parse.
    Parse { text: String },
    /// The program closure kind does not match the
    /// effect node kind.
    KindMismatch {
        node: ShaderEffectKind16,
        program: ShaderEffectKind16,
    },
}

impl fmt::Display for ShaderError16 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShaderError16::EmptyParams { name } => {
                write!(f, "stitchable {name}: no parameters, position required")
            }
            ShaderError16::MissingPosition { name, found } => write!(
                f,
                "stitchable {name}: first parameter must be float2 position, found {}",
                found.name16()
            ),
            ShaderError16::WrongReturn { name, found } => write!(
                f,
                "stitchable {name}: return must be half4 (color/layer) or float2 (distortion), found {}",
                found.name16()
            ),
            ShaderError16::WrongSecondParam { name, kind, found } => write!(
                f,
                "stitchable {name}: second parameter does not match {kind:?} effect (found {:?})",
                found.map(|p| p.name16())
            ),
            ShaderError16::UnsupportedArgument { name, index, found } => write!(
                f,
                "stitchable {name}: argument {index} type {} is unsupported",
                found.name16()
            ),
            ShaderError16::ArgumentMismatch { name, expected, found } => write!(
                f,
                "shader {name}: expected {expected} arguments, found {found}"
            ),
            ShaderError16::ArgumentTypeMismatch { name, index, expected, found } => write!(
                f,
                "shader {name}: argument {index} expected {}, found {}",
                expected.name16(),
                found.name16()
            ),
            ShaderError16::InvalidMaxSampleOffset { width, height } => {
                write!(f, "maxSampleOffset must be finite and >= 0, found ({width}, {height})")
            }
            ShaderError16::ColorOffsetNonZero { width, height } => {
                write!(f, "color effect maxSampleOffset is zero, found ({width}, {height})")
            }
            ShaderError16::Parse { text } => write!(f, "cannot parse stitchable signature: {text}"),
            ShaderError16::KindMismatch { node, program } => {
                write!(f, "effect node {node:?} cannot run {program:?} program")
            }
        }
    }
}

impl std::error::Error for ShaderError16 {}

/// Classify a stitchable signature into its effect
/// kind, refusing unsupported shapes typed.
///
/// - color: `half4 f(float2, half4, args...)`
/// - distortion: `float2 f(float2, args...)`
/// - layer: `half4 f(float2, Layer, args...)`
pub fn classify16(sig: &Signature16) -> Result<ShaderEffectKind16, ShaderError16> {
    let name = sig.name.clone();
    let first = match sig.params.first() {
        None => return Err(ShaderError16::EmptyParams { name }),
        Some(p) => *p,
    };
    if first != ParamType16::Float2 {
        return Err(ShaderError16::MissingPosition { name, found: first });
    }
    let second = sig.params.get(1).copied();
    let (kind, arg_start) = match sig.return_type {
        ParamType16::Half4 => match second {
            Some(ParamType16::Half4) => (ShaderEffectKind16::Color, 2),
            Some(ParamType16::Layer) => (ShaderEffectKind16::Layer, 2),
            other => {
                return Err(ShaderError16::WrongSecondParam {
                    name,
                    kind: ShaderEffectKind16::Color,
                    found: other,
                })
            }
        },
        ParamType16::Float2 => {
            // Distortion takes no color/layer parameter;
            // a half4 or Layer second parameter is the
            // color/layer shape with the wrong return.
            if matches!(second, Some(ParamType16::Half4) | Some(ParamType16::Layer)) {
                return Err(ShaderError16::WrongSecondParam {
                    name,
                    kind: ShaderEffectKind16::Distortion,
                    found: second,
                });
            }
            (ShaderEffectKind16::Distortion, 1)
        }
        other => return Err(ShaderError16::WrongReturn { name, found: other }),
    };
    for (i, p) in sig.params.iter().enumerate().skip(arg_start) {
        if !p.is_supported_arg16() {
            return Err(ShaderError16::UnsupportedArgument {
                name,
                index: i - arg_start,
                found: *p,
            });
        }
    }
    Ok(kind)
}

/// Parse a signature like
/// `half4 invert(float2 position, half4 color, float amount)`
/// or `half4 glow(float2 position, SwiftUI::Layer layer)`.
/// Parameter names are ignored; types are not.
pub fn parse_signature16(text: &str) -> Result<Signature16, ShaderError16> {
    let parse_err = || ShaderError16::Parse {
        text: text.to_string(),
    };
    let open = text.find('(').ok_or_else(parse_err)?;
    let close = text.rfind(')').ok_or_else(parse_err)?;
    if close < open {
        return Err(parse_err());
    }
    let head: Vec<&str> = text[..open].split_whitespace().collect();
    if head.len() != 2 {
        return Err(parse_err());
    }
    let return_type = parse_type16(head[0]).ok_or_else(parse_err)?;
    let name = head[1].trim_start_matches("[[stitchable]]").to_string();
    let inner = text[open + 1..close].trim();
    let mut params = Vec::new();
    if !inner.is_empty() {
        for part in inner.split(',') {
            let toks: Vec<&str> = part.split_whitespace().collect();
            if toks.is_empty() || toks.len() > 2 {
                return Err(parse_err());
            }
            params.push(parse_type16(toks[0]).ok_or_else(parse_err)?);
        }
    }
    Ok(Signature16 {
        name,
        return_type,
        params,
    })
}

fn parse_type16(tok: &str) -> Option<ParamType16> {
    Some(match tok {
        "float" => ParamType16::Float,
        "float2" => ParamType16::Float2,
        "float3" => ParamType16::Float3,
        "float4" => ParamType16::Float4,
        "half" => ParamType16::Half,
        "half2" => ParamType16::Half2,
        "half3" => ParamType16::Half3,
        "half4" => ParamType16::Half4,
        "Layer" | "SwiftUI::Layer" => ParamType16::Layer,
        "color" => ParamType16::Color,
        "boundingRect" => ParamType16::BoundingRect,
        "image" => ParamType16::Image,
        "data" => ParamType16::Data,
        "texture2d" | "texture" => ParamType16::Texture,
        "int" => ParamType16::Int,
        "bool" => ParamType16::Bool,
        _ => return None,
    })
}

/// One bound shader argument (`Shader.Argument`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ShaderArg16 {
    Float(f32),
    Float2([f32; 2]),
    Float3([f32; 3]),
    Float4([f32; 4]),
    Color([f32; 4]),
    BoundingRect([f32; 4]),
}

impl ShaderArg16 {
    pub fn param_type16(&self) -> ParamType16 {
        match self {
            ShaderArg16::Float(_) => ParamType16::Float,
            ShaderArg16::Float2(_) => ParamType16::Float2,
            ShaderArg16::Float3(_) => ParamType16::Float3,
            ShaderArg16::Float4(_) => ParamType16::Float4,
            ShaderArg16::Color(_) => ParamType16::Color,
            ShaderArg16::BoundingRect(_) => ParamType16::BoundingRect,
        }
    }

    /// Scalar view for closures: first component, or
    /// 0 for shapes without one (none currently).
    pub fn as_float16(&self) -> f32 {
        match self {
            ShaderArg16::Float(v) => *v,
            ShaderArg16::Float2(v) => v[0],
            ShaderArg16::Float3(v) => v[0],
            ShaderArg16::Float4(v) | ShaderArg16::Color(v) | ShaderArg16::BoundingRect(v) => v[0],
        }
    }
}

/// A stitchable function with its arguments bound,
/// validated against its signature at construction.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderFunction16 {
    pub name: String,
    pub kind: ShaderEffectKind16,
    pub args: Vec<ShaderArg16>,
}

impl ShaderFunction16 {
    pub fn new16(sig: &Signature16, args: Vec<ShaderArg16>) -> Result<Self, ShaderError16> {
        let kind = classify16(sig)?;
        let arg_start = match kind {
            ShaderEffectKind16::Distortion => 1,
            _ => 2,
        };
        let expected = &sig.params[arg_start..];
        if expected.len() != args.len() {
            return Err(ShaderError16::ArgumentMismatch {
                name: sig.name.clone(),
                expected: expected.len(),
                found: args.len(),
            });
        }
        for (i, (want, got)) in expected.iter().zip(args.iter()).enumerate() {
            // half/float widths are interchangeable for
            // scalar/vector arguments; color and
            // boundingRect must match exactly.
            let ok = *want == got.param_type16()
                || matches!(
                    (want, got.param_type16()),
                    (ParamType16::Half, ParamType16::Float)
                        | (ParamType16::Half2, ParamType16::Float2)
                        | (ParamType16::Half3, ParamType16::Float3)
                        | (ParamType16::Half4, ParamType16::Float4)
                );
            if !ok {
                return Err(ShaderError16::ArgumentTypeMismatch {
                    name: sig.name.clone(),
                    index: i,
                    expected: *want,
                    found: got.param_type16(),
                });
            }
        }
        Ok(ShaderFunction16 {
            name: sig.name.clone(),
            kind,
            args,
        })
    }
}

/// `CGSize`-shaped offset in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size16 {
    pub width: f32,
    pub height: f32,
}

impl Size16 {
    pub const ZERO: Size16 = Size16 {
        width: 0.0,
        height: 0.0,
    };
}

/// A rectangle in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect16 {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect16 {
    /// Expand by `offset` on every side (the source
    /// region an effect may sample from).
    pub fn expanded16(&self, offset: Size16) -> Rect16 {
        Rect16 {
            x: self.x - offset.width,
            y: self.y - offset.height,
            width: self.width + 2.0 * offset.width,
            height: self.height + 2.0 * offset.height,
        }
    }

    pub fn intersect16(&self, other: Rect16) -> Rect16 {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = (self.x + self.width).min(other.x + other.width);
        let bottom = (self.y + self.height).min(other.y + other.height);
        Rect16 {
            x,
            y,
            width: (right - x).max(0.0),
            height: (bottom - y).max(0.0),
        }
    }
}

/// The layer-effect options a specialization carries
/// (`.colorFilter` / `.distortionFilter`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EffectOptions16 {
    pub color_filter: bool,
    pub distortion_filter: bool,
}

/// What backs the view the effect is applied to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backing16 {
    Native,
    UIKitBacked,
    AppKitBacked,
}

/// What an effect node does to its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectDisposition16 {
    Apply,
    /// `isEnabled == false`: source passes through.
    Disabled,
    /// UIKit/AppKit-backed: placeholder, no filtering.
    Placeholder {
        log: String,
    },
}

/// One shader-effect node in the view tree.
#[derive(Debug, Clone, PartialEq)]
pub struct ShaderEffectNode16 {
    pub function: ShaderFunction16,
    pub is_enabled: bool,
    pub max_sample_offset: Size16,
    pub options: EffectOptions16,
}

impl ShaderEffectNode16 {
    pub fn kind16(&self) -> ShaderEffectKind16 {
        self.function.kind
    }

    /// `colorEffect(shader, isEnabled:)`: a layer
    /// effect with `.colorFilter` and zero offset.
    pub fn color_effect16(
        function: ShaderFunction16,
        is_enabled: bool,
    ) -> Result<Self, ShaderError16> {
        Self::build16(function, is_enabled, Size16::ZERO)
    }

    /// `distortionEffect(shader, maxSampleOffset:isEnabled:)`.
    pub fn distortion_effect16(
        function: ShaderFunction16,
        max_sample_offset: Size16,
        is_enabled: bool,
    ) -> Result<Self, ShaderError16> {
        Self::build16(function, is_enabled, max_sample_offset)
    }

    /// `layerEffect(shader, maxSampleOffset:isEnabled:)`.
    pub fn layer_effect16(
        function: ShaderFunction16,
        max_sample_offset: Size16,
        is_enabled: bool,
    ) -> Result<Self, ShaderError16> {
        Self::build16(function, is_enabled, max_sample_offset)
    }

    fn build16(
        function: ShaderFunction16,
        is_enabled: bool,
        max_sample_offset: Size16,
    ) -> Result<Self, ShaderError16> {
        if !max_sample_offset.width.is_finite()
            || !max_sample_offset.height.is_finite()
            || max_sample_offset.width < 0.0
            || max_sample_offset.height < 0.0
        {
            return Err(ShaderError16::InvalidMaxSampleOffset {
                width: max_sample_offset.width,
                height: max_sample_offset.height,
            });
        }
        if function.kind == ShaderEffectKind16::Color && max_sample_offset != Size16::ZERO {
            return Err(ShaderError16::ColorOffsetNonZero {
                width: max_sample_offset.width,
                height: max_sample_offset.height,
            });
        }
        let options = EffectOptions16 {
            color_filter: function.kind == ShaderEffectKind16::Color,
            distortion_filter: function.kind == ShaderEffectKind16::Distortion,
        };
        Ok(ShaderEffectNode16 {
            function,
            is_enabled,
            max_sample_offset,
            options,
        })
    }

    /// Resolve what this node does over `backing`.
    /// Backed views log and show a placeholder
    /// instead of filtering, even when enabled.
    pub fn disposition16(&self, backing: Backing16) -> EffectDisposition16 {
        if !self.is_enabled {
            return EffectDisposition16::Disabled;
        }
        match backing {
            Backing16::Native => EffectDisposition16::Apply,
            Backing16::UIKitBacked | Backing16::AppKitBacked => EffectDisposition16::Placeholder {
                log: format!(
                    "shader effect '{}' ({:?}) cannot filter a {:?}-backed view; showing placeholder",
                    self.function.name,
                    self.kind16(),
                    backing
                ),
            },
        }
    }

    /// Source region that must be rasterized to fill
    /// `dest`: expanded by `maxSampleOffset` when the
    /// effect applies, exactly `dest` otherwise.
    pub fn source_bounds16(&self, dest: Rect16, backing: Backing16) -> Rect16 {
        match self.disposition16(backing) {
            EffectDisposition16::Apply => dest.expanded16(self.max_sample_offset),
            _ => dest,
        }
    }

    /// Damage in destination space when `changed`
    /// source pixels move: expanded by
    /// `maxSampleOffset` (a destination pixel can
    /// sample that far away), clipped to `clip`.
    /// Disabled/placeholder nodes do not expand.
    pub fn damage_rect16(&self, changed: Rect16, clip: Rect16, backing: Backing16) -> Rect16 {
        match self.disposition16(backing) {
            EffectDisposition16::Apply => {
                changed.expanded16(self.max_sample_offset).intersect16(clip)
            }
            _ => changed.intersect16(clip),
        }
    }
}

/// A premultiplied RGBA image, row-major, channels
/// in `[0, 1]`. Pixel `(x, y)` has its center at
/// position `(x, y)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Image16 {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f32; 4]>,
}

impl Image16 {
    pub fn solid16(width: usize, height: usize, pixel: [f32; 4]) -> Image16 {
        Image16 {
            width,
            height,
            pixels: vec![pixel; width * height],
        }
    }

    pub fn pixel16(&self, x: usize, y: usize) -> [f32; 4] {
        self.pixels[y * self.width + x]
    }

    /// `Layer.sample(position)`: linearly filtered
    /// premultiplied RGBA. Outside the image the
    /// sample is transparent black; at the border the
    /// filter fades toward it.
    pub fn sample16(&self, position: [f32; 2]) -> [f32; 4] {
        let (x, y) = (position[0], position[1]);
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        let mut out = [0.0f32; 4];
        for (dx, wx) in [(0.0f32, 1.0 - fx), (1.0, fx)] {
            for (dy, wy) in [(0.0f32, 1.0 - fy), (1.0, fy)] {
                let px = x0 + dx;
                let py = y0 + dy;
                if px < 0.0 || py < 0.0 || px >= self.width as f32 || py >= self.height as f32 {
                    continue;
                }
                let p = self.pixel16(px as usize, py as usize);
                let w = wx * wy;
                for c in 0..4 {
                    out[c] += p[c] * w;
                }
            }
        }
        out
    }

    pub fn to_rgba8_16(&self) -> Vec<[u8; 4]> {
        self.pixels
            .iter()
            .map(|p| {
                let mut out = [0u8; 4];
                for c in 0..4 {
                    out[c] = (p[c].clamp(0.0, 1.0) * 255.0).round() as u8;
                }
                out
            })
            .collect()
    }
}

/// The `Layer` value handed to a layer-effect body.
pub struct LayerSampler16<'a> {
    image: &'a Image16,
}

impl LayerSampler16<'_> {
    pub fn sample16(&self, position: [f32; 2]) -> [f32; 4] {
        self.image.sample16(position)
    }
}

/// A stitchable body for CPU reference evaluation.
/// Arguments are the node's bound `ShaderArg16`s.
pub enum ShaderProgram16 {
    /// `half4(position, color, args...)`
    Color(Box<dyn Fn([f32; 2], [f32; 4], &[ShaderArg16]) -> [f32; 4]>),
    /// `float2(position, args...)` -> source position.
    Distortion(Box<dyn Fn([f32; 2], &[ShaderArg16]) -> [f32; 2]>),
    /// `half4(position, Layer, args...)`
    Layer(Box<dyn Fn([f32; 2], &LayerSampler16, &[ShaderArg16]) -> [f32; 4]>),
}

impl ShaderProgram16 {
    pub fn kind16(&self) -> ShaderEffectKind16 {
        match self {
            ShaderProgram16::Color(_) => ShaderEffectKind16::Color,
            ShaderProgram16::Distortion(_) => ShaderEffectKind16::Distortion,
            ShaderProgram16::Layer(_) => ShaderEffectKind16::Layer,
        }
    }
}

/// Result of a CPU reference evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalReport16 {
    pub image: Image16,
    pub disposition: EffectDisposition16,
    /// Distortion samples whose displacement exceeded
    /// `maxSampleOffset` and was clamped to it.
    pub clamped_samples: usize,
}

/// Placeholder shown for backed views: opaque magenta.
pub const PLACEHOLDER_PIXEL16: [f32; 4] = [1.0, 0.0, 1.0, 1.0];

fn clamp_premultiplied16(mut p: [f32; 4]) -> [f32; 4] {
    for c in 0..4 {
        p[c] = if p[c].is_finite() {
            p[c].clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    // Premultiplied invariant: rgb <= alpha.
    for c in 0..3 {
        p[c] = p[c].min(p[3]);
    }
    p
}

/// CPU reference evaluation of `node` over `source`.
/// Disabled nodes return the source unchanged without
/// running the program; backed views return the
/// placeholder; distortion displacement is clamped
/// per axis to `maxSampleOffset` before sampling.
pub fn evaluate16(
    node: &ShaderEffectNode16,
    source: &Image16,
    backing: Backing16,
    program: &ShaderProgram16,
) -> Result<EvalReport16, ShaderError16> {
    if program.kind16() != node.kind16() {
        return Err(ShaderError16::KindMismatch {
            node: node.kind16(),
            program: program.kind16(),
        });
    }
    let disposition = node.disposition16(backing);
    match &disposition {
        EffectDisposition16::Disabled => {
            return Ok(EvalReport16 {
                image: source.clone(),
                disposition,
                clamped_samples: 0,
            });
        }
        EffectDisposition16::Placeholder { .. } => {
            return Ok(EvalReport16 {
                image: Image16::solid16(source.width, source.height, PLACEHOLDER_PIXEL16),
                disposition,
                clamped_samples: 0,
            });
        }
        EffectDisposition16::Apply => {}
    }
    let args = &node.function.args;
    let mut clamped_samples = 0usize;
    let mut pixels = Vec::with_capacity(source.pixels.len());
    for y in 0..source.height {
        for x in 0..source.width {
            let pos = [x as f32, y as f32];
            let out = match program {
                ShaderProgram16::Color(f) => f(pos, source.pixel16(x, y), args),
                ShaderProgram16::Distortion(f) => {
                    let want = f(pos, args);
                    let max = node.max_sample_offset;
                    let dx = (want[0] - pos[0]).clamp(-max.width, max.width);
                    let dy = (want[1] - pos[1]).clamp(-max.height, max.height);
                    if dx != want[0] - pos[0] || dy != want[1] - pos[1] {
                        clamped_samples += 1;
                    }
                    source.sample16([pos[0] + dx, pos[1] + dy])
                }
                ShaderProgram16::Layer(f) => f(pos, &LayerSampler16 { image: source }, args),
            };
            pixels.push(clamp_premultiplied16(out));
        }
    }
    Ok(EvalReport16 {
        image: Image16 {
            width: source.width,
            height: source.height,
            pixels,
        },
        disposition,
        clamped_samples,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    fn func16(text: &str, args: Vec<ShaderArg16>) -> ShaderFunction16 {
        ShaderFunction16::new16(&parse_signature16(text).unwrap(), args).unwrap()
    }

    #[test]
    fn classify_three_kinds16() {
        assert_eq!(
            classify16(&parse_signature16("half4 invert(float2 position, half4 color)").unwrap()),
            Ok(ShaderEffectKind16::Color)
        );
        assert_eq!(
            classify16(&parse_signature16("float2 wave(float2 position, float time)").unwrap()),
            Ok(ShaderEffectKind16::Distortion)
        );
        assert_eq!(
            classify16(
                &parse_signature16(
                    "half4 glow(float2 position, SwiftUI::Layer layer, float4 tint)"
                )
                .unwrap()
            ),
            Ok(ShaderEffectKind16::Layer)
        );
    }

    #[test]
    fn refuse_unsupported_shapes16() {
        // Wrong return.
        assert!(matches!(
            classify16(&parse_signature16("float4 f(float2 position, half4 color)").unwrap()),
            Err(ShaderError16::WrongReturn { .. })
        ));
        // Missing position.
        assert!(matches!(
            classify16(&parse_signature16("half4 f(half4 color)").unwrap()),
            Err(ShaderError16::MissingPosition { .. })
        ));
        // Empty params.
        assert!(matches!(
            classify16(&parse_signature16("half4 f()").unwrap()),
            Err(ShaderError16::EmptyParams { .. })
        ));
        // half4 return with no color/layer second param.
        assert!(matches!(
            classify16(&parse_signature16("half4 f(float2 position, float amount)").unwrap()),
            Err(ShaderError16::WrongSecondParam { .. })
        ));
        // Distortion shape carrying a color parameter.
        assert!(matches!(
            classify16(&parse_signature16("float2 f(float2 position, half4 color)").unwrap()),
            Err(ShaderError16::WrongSecondParam { .. })
        ));
        // Unsupported argument types, typed with index.
        assert_eq!(
            classify16(&parse_signature16("half4 f(float2 p, half4 c, image img)").unwrap()),
            Err(ShaderError16::UnsupportedArgument {
                name: "f".to_string(),
                index: 0,
                found: ParamType16::Image
            })
        );
        assert!(matches!(
            classify16(&parse_signature16("float2 f(float2 p, int n)").unwrap()),
            Err(ShaderError16::UnsupportedArgument {
                found: ParamType16::Int,
                ..
            })
        ));
        assert!(matches!(
            classify16(&parse_signature16("half4 f(float2 p, Layer l, texture2d t)").unwrap()),
            Err(ShaderError16::UnsupportedArgument {
                found: ParamType16::Texture,
                ..
            })
        ));
        // Unparseable text.
        assert!(matches!(
            parse_signature16("invert"),
            Err(ShaderError16::Parse { .. })
        ));
    }

    #[test]
    fn argument_binding_validated16() {
        let sig =
            parse_signature16("half4 tint(float2 p, half4 c, float amount, color tint)").unwrap();
        assert!(matches!(
            ShaderFunction16::new16(&sig, vec![ShaderArg16::Float(0.5)]),
            Err(ShaderError16::ArgumentMismatch {
                expected: 2,
                found: 1,
                ..
            })
        ));
        assert!(matches!(
            ShaderFunction16::new16(
                &sig,
                vec![
                    ShaderArg16::Float2([0.0, 0.0]),
                    ShaderArg16::Color([1.0; 4])
                ]
            ),
            Err(ShaderError16::ArgumentTypeMismatch { index: 0, .. })
        ));
        let ok = ShaderFunction16::new16(
            &sig,
            vec![
                ShaderArg16::Float(0.5),
                ShaderArg16::Color([1.0, 0.0, 0.0, 1.0]),
            ],
        )
        .unwrap();
        assert_eq!(ok.kind, ShaderEffectKind16::Color);
        assert_eq!(ok.args.len(), 2);
    }

    #[test]
    fn color_effect_inverts_exact_pixels16() {
        let src = Image16 {
            width: 2,
            height: 2,
            pixels: vec![
                [0.25, 0.5, 0.75, 1.0],
                [0.0, 0.0, 0.0, 1.0],
                [1.0, 1.0, 1.0, 1.0],
                [0.5, 0.25, 0.0, 0.5],
            ],
        };
        let node = ShaderEffectNode16::color_effect16(
            func16("half4 invert(float2 p, half4 c)", vec![]),
            true,
        )
        .unwrap();
        assert!(node.options.color_filter);
        assert!(!node.options.distortion_filter);
        assert_eq!(node.max_sample_offset, Size16::ZERO);
        let program = ShaderProgram16::Color(Box::new(|_pos, c, _args| {
            [c[3] - c[0], c[3] - c[1], c[3] - c[2], c[3]]
        }));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.disposition, EffectDisposition16::Apply);
        assert_eq!(report.clamped_samples, 0);
        assert_eq!(
            report.image.pixels,
            vec![
                [0.75, 0.5, 0.25, 1.0],
                [1.0, 1.0, 1.0, 1.0],
                [0.0, 0.0, 0.0, 1.0],
                [0.0, 0.25, 0.5, 0.5],
            ]
        );
        assert_eq!(report.image.to_rgba8_16()[0], [191, 128, 64, 255]);
    }

    #[test]
    fn color_effect_tint_argument16() {
        let src = Image16::solid16(1, 1, [0.5, 0.5, 0.5, 1.0]);
        let node = ShaderEffectNode16::color_effect16(
            func16(
                "half4 scale(float2 p, half4 c, float amount)",
                vec![ShaderArg16::Float(0.5)],
            ),
            true,
        )
        .unwrap();
        let program = ShaderProgram16::Color(Box::new(|_pos, c, args| {
            let k = args[0].as_float16();
            [c[0] * k, c[1] * k, c[2] * k, c[3]]
        }));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.image.pixels, vec![[0.25, 0.25, 0.25, 1.0]]);
    }

    #[test]
    fn distortion_bounded_by_max_sample_offset16() {
        // Row of distinct grays; shader asks to sample
        // 10px right, maxSampleOffset bounds it to 1.
        let src = Image16 {
            width: 4,
            height: 1,
            pixels: vec![
                [0.0, 0.0, 0.0, 1.0],
                [0.25, 0.25, 0.25, 1.0],
                [0.5, 0.5, 0.5, 1.0],
                [0.75, 0.75, 0.75, 1.0],
            ],
        };
        let node = ShaderEffectNode16::distortion_effect16(
            func16("float2 shift(float2 p)", vec![]),
            Size16 {
                width: 1.0,
                height: 0.0,
            },
            true,
        )
        .unwrap();
        assert!(node.options.distortion_filter);
        assert!(!node.options.color_filter);
        let program = ShaderProgram16::Distortion(Box::new(|pos, _args| [pos[0] + 10.0, pos[1]]));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.clamped_samples, 4);
        // Each pixel takes its right neighbor; the last
        // samples past the border and fades to half.
        assert_eq!(
            report.image.pixels,
            vec![
                [0.25, 0.25, 0.25, 1.0],
                [0.5, 0.5, 0.5, 1.0],
                [0.75, 0.75, 0.75, 1.0],
                [0.0, 0.0, 0.0, 0.0],
            ]
        );
    }

    #[test]
    fn distortion_half_pixel_bilinear16() {
        let src = Image16 {
            width: 2,
            height: 1,
            pixels: vec![[0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0, 1.0]],
        };
        let node = ShaderEffectNode16::distortion_effect16(
            func16("float2 shift(float2 p)", vec![]),
            Size16 {
                width: 2.0,
                height: 0.0,
            },
            true,
        )
        .unwrap();
        let program = ShaderProgram16::Distortion(Box::new(|pos, _args| [pos[0] + 0.5, pos[1]]));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.clamped_samples, 0);
        assert_eq!(
            report.image.pixels,
            vec![[0.5, 0.5, 0.5, 1.0], [0.5, 0.5, 0.5, 0.5]]
        );
    }

    #[test]
    fn layer_effect_samples_and_tints16() {
        let src = Image16 {
            width: 2,
            height: 1,
            pixels: vec![[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]],
        };
        let node = ShaderEffectNode16::layer_effect16(
            func16("half4 flip(float2 p, Layer layer)", vec![]),
            Size16 {
                width: 1.0,
                height: 0.0,
            },
            true,
        )
        .unwrap();
        assert_eq!(node.options, EffectOptions16::default());
        // Sample the mirrored position.
        let program = ShaderProgram16::Layer(Box::new(|pos, layer, _args| {
            layer.sample16([1.0 - pos[0], pos[1]])
        }));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(
            report.image.pixels,
            vec![[0.0, 0.0, 1.0, 1.0], [1.0, 0.0, 0.0, 1.0]]
        );
        // Sampling far outside is transparent black.
        assert_eq!(src.sample16([10.0, 0.0]), [0.0, 0.0, 0.0, 0.0]);
        // Midpoint is the exact linear blend.
        assert_eq!(src.sample16([0.5, 0.0]), [0.5, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn disabled_passes_through_unchanged16() {
        let src = Image16::solid16(2, 2, [0.25, 0.5, 0.75, 1.0]);
        let node = ShaderEffectNode16::color_effect16(
            func16("half4 invert(float2 p, half4 c)", vec![]),
            false,
        )
        .unwrap();
        let calls = Rc::new(Cell::new(0usize));
        let seen = calls.clone();
        let program = ShaderProgram16::Color(Box::new(move |_pos, _c, _args| {
            seen.set(seen.get() + 1);
            [0.0, 0.0, 0.0, 0.0]
        }));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.disposition, EffectDisposition16::Disabled);
        assert_eq!(report.image, src);
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn backed_views_placeholder_with_log16() {
        let src = Image16::solid16(2, 1, [0.0, 1.0, 0.0, 1.0]);
        let node = ShaderEffectNode16::distortion_effect16(
            func16("float2 wave(float2 p)", vec![]),
            Size16 {
                width: 4.0,
                height: 4.0,
            },
            true,
        )
        .unwrap();
        let program = ShaderProgram16::Distortion(Box::new(|pos, _args| pos));
        for backing in [Backing16::UIKitBacked, Backing16::AppKitBacked] {
            let report = evaluate16(&node, &src, backing, &program).unwrap();
            match &report.disposition {
                EffectDisposition16::Placeholder { log } => {
                    assert!(log.contains("wave"), "{log}");
                    assert!(log.contains("placeholder"), "{log}");
                }
                other => panic!("expected placeholder, got {other:?}"),
            }
            assert_eq!(report.image.pixels, vec![PLACEHOLDER_PIXEL16; 2]);
        }
    }

    #[test]
    fn bounds_and_damage_expand_by_offset16() {
        let node = ShaderEffectNode16::distortion_effect16(
            func16("float2 wave(float2 p)", vec![]),
            Size16 {
                width: 3.0,
                height: 2.0,
            },
            true,
        )
        .unwrap();
        let dest = Rect16 {
            x: 10.0,
            y: 10.0,
            width: 20.0,
            height: 10.0,
        };
        assert_eq!(
            node.source_bounds16(dest, Backing16::Native),
            Rect16 {
                x: 7.0,
                y: 8.0,
                width: 26.0,
                height: 14.0
            }
        );
        let clip = Rect16 {
            x: 0.0,
            y: 0.0,
            width: 24.0,
            height: 24.0,
        };
        assert_eq!(
            node.damage_rect16(dest, clip, Backing16::Native),
            Rect16 {
                x: 7.0,
                y: 8.0,
                width: 17.0,
                height: 14.0
            }
        );
        // Color effect: zero offset, no expansion.
        let color = ShaderEffectNode16::color_effect16(
            func16("half4 invert(float2 p, half4 c)", vec![]),
            true,
        )
        .unwrap();
        assert_eq!(color.source_bounds16(dest, Backing16::Native), dest);
        assert_eq!(
            color.damage_rect16(dest, clip, Backing16::Native),
            dest.intersect16(clip)
        );
        // Disabled distortion: no expansion either.
        let off = ShaderEffectNode16::distortion_effect16(
            func16("float2 wave(float2 p)", vec![]),
            Size16 {
                width: 3.0,
                height: 2.0,
            },
            false,
        )
        .unwrap();
        assert_eq!(off.source_bounds16(dest, Backing16::Native), dest);
        assert_eq!(
            off.damage_rect16(dest, clip, Backing16::Native),
            dest.intersect16(clip)
        );
    }

    #[test]
    fn invalid_offsets_refused16() {
        let f = || func16("float2 wave(float2 p)", vec![]);
        assert!(matches!(
            ShaderEffectNode16::distortion_effect16(
                f(),
                Size16 {
                    width: -1.0,
                    height: 0.0
                },
                true
            ),
            Err(ShaderError16::InvalidMaxSampleOffset { .. })
        ));
        assert!(matches!(
            ShaderEffectNode16::layer_effect16(
                func16("half4 glow(float2 p, Layer l)", vec![]),
                Size16 {
                    width: f32::NAN,
                    height: 0.0
                },
                true
            ),
            Err(ShaderError16::InvalidMaxSampleOffset { .. })
        ));
        // Color node built through the generic path with
        // a nonzero offset is a shape error.
        assert!(matches!(
            ShaderEffectNode16::build16(
                func16("half4 invert(float2 p, half4 c)", vec![]),
                true,
                Size16 {
                    width: 1.0,
                    height: 0.0
                }
            ),
            Err(ShaderError16::ColorOffsetNonZero { .. })
        ));
    }

    #[test]
    fn kind_mismatch_and_premultiplied_clamp16() {
        let src = Image16::solid16(1, 1, [0.5, 0.5, 0.5, 1.0]);
        let node = ShaderEffectNode16::color_effect16(
            func16("half4 bad(float2 p, half4 c)", vec![]),
            true,
        )
        .unwrap();
        let wrong = ShaderProgram16::Distortion(Box::new(|pos, _args| pos));
        assert!(matches!(
            evaluate16(&node, &src, Backing16::Native, &wrong),
            Err(ShaderError16::KindMismatch { .. })
        ));
        // Output is clamped to premultiplied validity.
        let program = ShaderProgram16::Color(Box::new(|_pos, _c, _args| [2.0, -1.0, 0.75, 0.5]));
        let report = evaluate16(&node, &src, Backing16::Native, &program).unwrap();
        assert_eq!(report.image.pixels, vec![[0.5, 0.0, 0.5, 0.5]]);
    }
}
