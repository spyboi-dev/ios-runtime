//! Round 13: PDF annotation appearance generation, TrueType
//! hinting instruction execution, PNG Adam7 interlace pass
//! ordering, and gradient color stop interpolation in CIE Lab
//! space.

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round13Error {
    InvalidAnnotation(String),
    InvalidHinting(String),
    InvalidInterlace(String),
    InvalidGradient(String),
}

impl fmt::Display for Round13Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round13Error::InvalidAnnotation(m) => {
                write!(f, "invalid annotation: {m}")
            }
            Round13Error::InvalidHinting(m) => {
                write!(f, "invalid hinting program: {m}")
            }
            Round13Error::InvalidInterlace(m) => {
                write!(f, "invalid interlace geometry: {m}")
            }
            Round13Error::InvalidGradient(m) => {
                write!(f, "invalid gradient: {m}")
            }
        }
    }
}

impl std::error::Error for Round13Error {}

pub type Round13Result<T> = Result<T, Round13Error>;

fn err_ann(msg: &str) -> Round13Error {
    Round13Error::InvalidAnnotation(msg.to_string())
}

fn err_hint(msg: &str) -> Round13Error {
    Round13Error::InvalidHinting(msg.to_string())
}

fn err_int(msg: &str) -> Round13Error {
    Round13Error::InvalidInterlace(msg.to_string())
}

fn err_grad(msg: &str) -> Round13Error {
    Round13Error::InvalidGradient(msg.to_string())
}

// ---------------------------------------------------------------------
// PDF annotation appearances (ISO 32000 section 12.5)
// ---------------------------------------------------------------------

/// Annotation subtypes with generated appearances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotSubtype13 {
    Text,
    Square,
    Circle,
    Line,
    Highlight,
    FreeText,
    Stamp,
    Link,
}

/// Annotation flags (ISO 32000 table 165). Only the bits that
/// affect appearance generation and visibility are modeled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnnotFlags13 {
    pub invisible: bool,
    pub hidden: bool,
    pub print: bool,
    pub no_view: bool,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Annotation13 {
    pub subtype: AnnotSubtype13,
    /// [x0, y0, x1, y1] in default user space.
    pub rect: [f64; 4],
    pub border_width: f64,
    /// Stroke color as DeviceRGB components; None means no stroke.
    pub stroke: Option<[f64; 3]>,
    /// Fill color as DeviceRGB components; None means no fill.
    pub fill: Option<[f64; 3]>,
    /// Constant opacity, 0.0..=1.0.
    pub opacity: f64,
    pub flags: AnnotFlags13,
    pub contents: Option<String>,
    /// Highlight quadpoints: groups of 8 coordinates
    /// (x1 y1 x2 y2 x3 y3 x4 y4) in the order upper-left,
    /// upper-right, lower-left, lower-right.
    pub quadpoints: Vec<f64>,
    /// Line endpoints [x0, y0, x1, y1].
    pub line: Option<[f64; 4]>,
    /// FreeText font size in points.
    pub font_size: f64,
    /// Link destination page index.
    pub dest_page: Option<usize>,
}

impl Annotation13 {
    pub fn new(subtype: AnnotSubtype13, rect: [f64; 4]) -> Self {
        Annotation13 {
            subtype,
            rect,
            border_width: 1.0,
            stroke: Some([0.0, 0.0, 0.0]),
            fill: None,
            opacity: 1.0,
            flags: AnnotFlags13 {
                print: true,
                ..AnnotFlags13::default()
            },
            contents: None,
            quadpoints: Vec::new(),
            line: None,
            font_size: 12.0,
            dest_page: None,
        }
    }
}

fn check_color13(c: [f64; 3]) -> Round13Result<()> {
    for v in c {
        if !(0.0..=1.0).contains(&v) || !v.is_finite() {
            return Err(err_ann("color component outside 0..=1"));
        }
    }
    Ok(())
}

/// Validates an annotation dictionary's shape. Every refusal
/// names the broken rule.
pub fn validate_annotation13(a: &Annotation13) -> Round13Result<()> {
    let [x0, y0, x1, y1] = a.rect;
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return Err(err_ann("rect has non-finite coordinate"));
    }
    if x1 <= x0 || y1 <= y0 {
        return Err(err_ann("rect has no positive area"));
    }
    if !a.border_width.is_finite() || a.border_width < 0.0 {
        return Err(err_ann("border width is negative"));
    }
    if !(0.0..=1.0).contains(&a.opacity) || !a.opacity.is_finite() {
        return Err(err_ann("opacity outside 0..=1"));
    }
    if let Some(c) = a.stroke {
        check_color13(c)?;
    }
    if let Some(c) = a.fill {
        check_color13(c)?;
    }
    match a.subtype {
        AnnotSubtype13::Highlight => {
            if a.quadpoints.is_empty() || a.quadpoints.len() % 8 != 0 {
                return Err(err_ann(
                    "highlight quadpoints must be groups of 8",
                ));
            }
            if !a.quadpoints.iter().all(|v| v.is_finite()) {
                return Err(err_ann("quadpoint is non-finite"));
            }
            if a.fill.is_none() {
                return Err(err_ann("highlight needs a fill color"));
            }
        }
        AnnotSubtype13::Line => {
            let l = a.line.ok_or_else(|| err_ann("line needs endpoints"))?;
            if !l.iter().all(|v| v.is_finite()) {
                return Err(err_ann("line endpoint is non-finite"));
            }
            if l[0] == l[2] && l[1] == l[3] {
                return Err(err_ann("line endpoints coincide"));
            }
        }
        AnnotSubtype13::FreeText => {
            match &a.contents {
                Some(s) if !s.trim().is_empty() => {}
                _ => return Err(err_ann("freetext needs contents")),
            }
            if !a.font_size.is_finite() || a.font_size <= 0.0 {
                return Err(err_ann("freetext font size must be positive"));
            }
        }
        AnnotSubtype13::Link => {
            if a.dest_page.is_none() {
                return Err(err_ann("link needs a destination"));
            }
        }
        _ => {}
    }
    Ok(())
}

/// The appearance bounding box: the rect expanded by half the
/// border width on every side for stroked shapes, so the stroke
/// is not clipped. Text and Link annotations have no stroke
/// expansion.
pub fn appearance_bbox13(a: &Annotation13) -> [f64; 4] {
    let [x0, y0, x1, y1] = a.rect;
    let expand = match a.subtype {
        AnnotSubtype13::Square
        | AnnotSubtype13::Circle
        | AnnotSubtype13::Line
        | AnnotSubtype13::Stamp => a.border_width / 2.0,
        _ => 0.0,
    };
    [x0 - expand, y0 - expand, x1 + expand, y1 + expand]
}

/// Whether the annotation renders in the given context. Hidden
/// and invisible annotations never render; no-view annotations
/// render only when printing, and printing requires the print
/// flag.
pub fn annotation_visible13(a: &Annotation13, printing: bool) -> bool {
    if a.flags.invisible || a.flags.hidden {
        return false;
    }
    if printing {
        return a.flags.print;
    }
    !a.flags.no_view
}

fn fmt_num13(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn escape_pdf_string13(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\{:03o}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// A generated appearance stream: the content-stream operators
/// plus the resource entries the stream references.
#[derive(Debug, Clone, PartialEq)]
pub struct Appearance13 {
    pub bbox: [f64; 4],
    pub stream: String,
    /// ExtGState entries the stream names, as (name, alpha).
    pub ext_gstates: Vec<(String, f64)>,
    /// Font resources the stream names.
    pub fonts: Vec<String>,
}

/// Generates the normal appearance stream for an annotation.
/// Coordinates are emitted in appearance space (origin at the
/// bbox lower-left), matching how a viewer draws the XObject.
pub fn generate_appearance13(a: &Annotation13) -> Round13Result<Appearance13> {
    validate_annotation13(a)?;
    let bbox = appearance_bbox13(a);
    let ox = bbox[0];
    let oy = bbox[1];
    let w = bbox[2] - bbox[0];
    let h = bbox[3] - bbox[1];
    let mut ops: Vec<String> = Vec::new();
    let mut ext_gstates: Vec<(String, f64)> = Vec::new();
    let mut fonts: Vec<String> = Vec::new();
    ops.push("q".to_string());
    if a.opacity < 1.0 {
        ext_gstates.push(("GS13".to_string(), a.opacity));
        ops.push("/GS13 gs".to_string());
    }
    let set_fill = |ops: &mut Vec<String>, c: [f64; 3]| {
        ops.push(format!(
            "{} {} {} rg",
            fmt_num13(c[0]),
            fmt_num13(c[1]),
            fmt_num13(c[2])
        ));
    };
    let set_stroke = |ops: &mut Vec<String>, c: [f64; 3]| {
        ops.push(format!(
            "{} {} {} RG",
            fmt_num13(c[0]),
            fmt_num13(c[1]),
            fmt_num13(c[2])
        ));
    };
    match a.subtype {
        AnnotSubtype13::Square | AnnotSubtype13::Stamp => {
            let half = a.border_width / 2.0;
            if let Some(c) = a.fill {
                set_fill(&mut ops, c);
            }
            if let Some(c) = a.stroke {
                set_stroke(&mut ops, c);
                ops.push(format!("{} w", fmt_num13(a.border_width)));
            }
            ops.push(format!(
                "{} {} {} {} re",
                fmt_num13(half),
                fmt_num13(half),
                fmt_num13(w - a.border_width),
                fmt_num13(h - a.border_width)
            ));
            ops.push(
                match (a.fill.is_some(), a.stroke.is_some()) {
                    (true, true) => "B",
                    (true, false) => "f",
                    _ => "S",
                }
                .to_string(),
            );
            if a.subtype == AnnotSubtype13::Stamp {
                if let Some(text) = &a.contents {
                    fonts.push("Helv".to_string());
                    let size = (h * 0.5).min(24.0);
                    ops.push("BT".to_string());
                    ops.push(format!("/Helv {} Tf", fmt_num13(size)));
                    ops.push(format!(
                        "{} {} Td",
                        fmt_num13(half + 2.0),
                        fmt_num13(h / 2.0 - size * 0.35)
                    ));
                    ops.push(format!("({}) Tj", escape_pdf_string13(text)));
                    ops.push("ET".to_string());
                }
            }
        }
        AnnotSubtype13::Circle => {
            let half = a.border_width / 2.0;
            if let Some(c) = a.fill {
                set_fill(&mut ops, c);
            }
            if let Some(c) = a.stroke {
                set_stroke(&mut ops, c);
                ops.push(format!("{} w", fmt_num13(a.border_width)));
            }
            // Ellipse via four cubic Beziers, kappa for a circle.
            let k = 0.552_284_749_830_793_6;
            let rx = (w - a.border_width) / 2.0;
            let ry = (h - a.border_width) / 2.0;
            let cx = w / 2.0;
            let cy = h / 2.0;
            ops.push(format!(
                "{} {} m",
                fmt_num13(cx + rx),
                fmt_num13(cy)
            ));
            ops.push(format!(
                "{} {} {} {} {} {} c",
                fmt_num13(cx + rx),
                fmt_num13(cy + k * ry),
                fmt_num13(cx + k * rx),
                fmt_num13(cy + ry),
                fmt_num13(cx),
                fmt_num13(cy + ry)
            ));
            ops.push(format!(
                "{} {} {} {} {} {} c",
                fmt_num13(cx - k * rx),
                fmt_num13(cy + ry),
                fmt_num13(cx - rx),
                fmt_num13(cy + k * ry),
                fmt_num13(cx - rx),
                fmt_num13(cy)
            ));
            ops.push(format!(
                "{} {} {} {} {} {} c",
                fmt_num13(cx - rx),
                fmt_num13(cy - k * ry),
                fmt_num13(cx - k * rx),
                fmt_num13(cy - ry),
                fmt_num13(cx),
                fmt_num13(cy - ry)
            ));
            ops.push(format!(
                "{} {} {} {} {} {} c",
                fmt_num13(cx + k * rx),
                fmt_num13(cy - ry),
                fmt_num13(cx + rx),
                fmt_num13(cy - k * ry),
                fmt_num13(cx + rx),
                fmt_num13(cy)
            ));
            ops.push("h".to_string());
            ops.push(
                match (a.fill.is_some(), a.stroke.is_some()) {
                    (true, true) => "B",
                    (true, false) => "f",
                    _ => "S",
                }
                .to_string(),
            );
            let _ = half;
        }
        AnnotSubtype13::Line => {
            let l = a.line.unwrap();
            if let Some(c) = a.stroke {
                set_stroke(&mut ops, c);
            }
            ops.push(format!("{} w", fmt_num13(a.border_width)));
            ops.push(format!(
                "{} {} m",
                fmt_num13(l[0] - ox),
                fmt_num13(l[1] - oy)
            ));
            ops.push(format!(
                "{} {} l",
                fmt_num13(l[2] - ox),
                fmt_num13(l[3] - oy)
            ));
            ops.push("S".to_string());
        }
        AnnotSubtype13::Highlight => {
            // Highlights blend with Multiply so text stays readable.
            ext_gstates.push(("GS13M".to_string(), a.opacity));
            ops.push("/GS13M gs".to_string());
            if let Some(c) = a.fill {
                set_fill(&mut ops, c);
            }
            for quad in a.quadpoints.chunks_exact(8) {
                // Quadpoint order: UL, UR, LL, LR. Path goes
                // UL -> UR -> LR -> LL.
                let pts = [
                    (quad[0], quad[1]),
                    (quad[2], quad[3]),
                    (quad[6], quad[7]),
                    (quad[4], quad[5]),
                ];
                ops.push(format!(
                    "{} {} m",
                    fmt_num13(pts[0].0 - ox),
                    fmt_num13(pts[0].1 - oy)
                ));
                for p in &pts[1..] {
                    ops.push(format!(
                        "{} {} l",
                        fmt_num13(p.0 - ox),
                        fmt_num13(p.1 - oy)
                    ));
                }
                ops.push("h".to_string());
            }
            ops.push("f".to_string());
        }
        AnnotSubtype13::FreeText => {
            fonts.push("Helv".to_string());
            if let Some(c) = a.fill {
                set_fill(&mut ops, c);
                ops.push(format!(
                    "0 0 {} {} re",
                    fmt_num13(w),
                    fmt_num13(h)
                ));
                ops.push("f".to_string());
            }
            if let Some(c) = a.stroke {
                set_stroke(&mut ops, c);
                ops.push(format!("{} w", fmt_num13(a.border_width)));
                ops.push(format!(
                    "0 0 {} {} re",
                    fmt_num13(w),
                    fmt_num13(h)
                ));
                ops.push("S".to_string());
            }
            let text = a.contents.as_deref().unwrap_or("");
            // Text color: stroke color doubles as the text color
            // when present, else black.
            let tc = a.stroke.unwrap_or([0.0, 0.0, 0.0]);
            set_fill(&mut ops, tc);
            ops.push("BT".to_string());
            ops.push(format!("/Helv {} Tf", fmt_num13(a.font_size)));
            ops.push(format!(
                "2 {} Td",
                fmt_num13(h - a.font_size - 2.0)
            ));
            for (i, line) in text.lines().enumerate() {
                if i > 0 {
                    ops.push(format!("0 {} Td", fmt_num13(-a.font_size * 1.2)));
                }
                ops.push(format!("({}) Tj", escape_pdf_string13(line)));
            }
            ops.push("ET".to_string());
        }
        AnnotSubtype13::Text => {
            // Sticky-note icon: a filled square with a folded
            // corner triangle, drawn in the stroke color.
            let c = a.stroke.unwrap_or([1.0, 0.85, 0.0]);
            set_fill(&mut ops, c);
            ops.push(format!(
                "0 0 {} {} re",
                fmt_num13(w),
                fmt_num13(h)
            ));
            ops.push("f".to_string());
            let fold = (w.min(h)) * 0.3;
            ops.push("0.7 0.7 0.7 rg".to_string());
            ops.push(format!("{} {} m", fmt_num13(w - fold), fmt_num13(h)));
            ops.push(format!("{} {} l", fmt_num13(w), fmt_num13(h - fold)));
            ops.push(format!("{} {} l", fmt_num13(w - fold), fmt_num13(h - fold)));
            ops.push("h".to_string());
            ops.push("f".to_string());
        }
        AnnotSubtype13::Link => {
            // Links draw nothing by default; a border appears only
            // with a positive border width and a stroke color.
            if a.border_width > 0.0 {
                if let Some(c) = a.stroke {
                    set_stroke(&mut ops, c);
                    ops.push(format!("{} w", fmt_num13(a.border_width)));
                    ops.push(format!(
                        "0 0 {} {} re",
                        fmt_num13(w),
                        fmt_num13(h)
                    ));
                    ops.push("S".to_string());
                }
            }
        }
    }
    ops.push("Q".to_string());
    Ok(Appearance13 {
        bbox,
        stream: ops.join("\n"),
        ext_gstates,
        fonts,
    })
}

/// Counts how many of the annotations would render in the given
/// context (screen when `printing` is false).
pub fn count_visible13(annots: &[Annotation13], printing: bool) -> usize {
    annots
        .iter()
        .filter(|a| annotation_visible13(a, printing))
        .count()
}

// ---------------------------------------------------------------------
// TrueType hinting instruction execution
// ---------------------------------------------------------------------
//
// A bytecode interpreter for the TrueType instruction set over
// F26Dot6 fixed-point coordinates (64 = 1 pixel). It executes
// the font program (FDEF/IDEF definitions), the control value
// program, and glyph instructions against twilight (zone 0) and
// glyph (zone 1) points. Movement follows the projection and
// freedom vectors: a point moves along the freedom vector by
// the amount that changes its projection by the requested
// distance.

/// One hinting point in F26Dot6 coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HintPoint13 {
    pub x: i32,
    pub y: i32,
    pub on_curve: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HintZone13 {
    pub orig: Vec<HintPoint13>,
    pub cur: Vec<HintPoint13>,
    pub touched_x: Vec<bool>,
    pub touched_y: Vec<bool>,
    /// Contour ranges as (first, last) inclusive point indexes.
    pub contours: Vec<(usize, usize)>,
}

impl HintZone13 {
    fn new13(count: usize) -> Self {
        HintZone13 {
            orig: vec![
                HintPoint13 {
                    x: 0,
                    y: 0,
                    on_curve: true,
                };
                count
            ],
            cur: vec![
                HintPoint13 {
                    x: 0,
                    y: 0,
                    on_curve: true,
                };
                count
            ],
            touched_x: vec![false; count],
            touched_y: vec![false; count],
            contours: Vec::new(),
        }
    }
}

/// Rounding state: period, phase, and threshold in F26Dot6,
/// plus whether rounding is active at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundState13 {
    pub period: i32,
    pub phase: i32,
    pub threshold: i32,
    pub active: bool,
}

impl RoundState13 {
    pub fn grid13() -> Self {
        RoundState13 {
            period: 64,
            phase: 0,
            threshold: 32,
            active: true,
        }
    }
}

/// Super-rounding: rounds `v` to the nearest multiple of
/// `period` offset by `phase`, where `threshold` is how far
/// past a multiple the value must be before it rounds up.
pub fn super_round13(v: i32, period: i32, phase: i32, threshold: i32) -> i32 {
    if period <= 0 {
        return v;
    }
    let shifted = v as i64 - phase as i64 + threshold as i64;
    let q = shifted.div_euclid(period as i64);
    (q * period as i64 + phase as i64) as i32
}

/// Rounds up to the next grid multiple (RUTG semantics).
pub fn round_up_grid13(v: i32) -> i32 {
    (v as i64).div_euclid(64) as i32 * 64
        + if (v as i64).rem_euclid(64) == 0 { 0 } else { 64 }
}

/// Rounds down to the previous grid multiple (RDTG semantics).
pub fn round_down_grid13(v: i32) -> i32 {
    (v as i64).div_euclid(64) as i32 * 64
}

const MAX_STACK13: usize = 1024;
const MAX_CALL_DEPTH13: usize = 32;

pub struct HintEngine13 {
    pub ppem: i32,
    /// Point size in F26Dot6 (points * 64), pushed by MPS.
    pub point_size: i32,
    pub upem: i32,
    cvt: Vec<i32>,
    storage: Vec<i32>,
    zones: [HintZone13; 2],
    stack: Vec<i32>,
    functions: HashMap<u32, Vec<u8>>,
    idefs: HashMap<u8, Vec<u8>>,
    // Graphics state.
    proj: (i32, i32), // F2Dot14
    free: (i32, i32), // F2Dot14
    rp0: usize,
    rp1: usize,
    rp2: usize,
    zp0: usize,
    zp1: usize,
    zp2: usize,
    round_state: RoundState13,
    loop_count: usize,
    delta_base: i32,
    delta_shift: i32,
    cut_in: i32,
    single_width: i32,
    single_width_cut_in: i32,
    auto_flip: bool,
    min_distance: i32,
    scan_ctrl: i32,
    scan_type: i32,
    inst_ctrl: i32,
    pub max_steps: usize,
}

impl HintEngine13 {
    /// Creates an engine. `cvt_font_units` are control values in
    /// font units, converted to F26Dot6 at the given ppem.
    pub fn new13(
        ppem: i32,
        upem: i32,
        cvt_font_units: &[i32],
        twilight_count: usize,
    ) -> Round13Result<Self> {
        if ppem <= 0 || upem <= 0 {
            return Err(err_hint("ppem and upem must be positive"));
        }
        let cvt = cvt_font_units
            .iter()
            .map(|&v| (v as i64 * ppem as i64 * 64 / upem as i64) as i32)
            .collect();
        Ok(HintEngine13 {
            ppem,
            point_size: ppem * 64,
            upem,
            cvt,
            storage: vec![0; 64],
            zones: [HintZone13::new13(twilight_count), HintZone13::new13(0)],
            stack: Vec::new(),
            functions: HashMap::new(),
            idefs: HashMap::new(),
            proj: (16384, 0),
            free: (16384, 0),
            rp0: 0,
            rp1: 0,
            rp2: 0,
            zp0: 1,
            zp1: 1,
            zp2: 1,
            round_state: RoundState13::grid13(),
            loop_count: 1,
            delta_base: 9,
            delta_shift: 3,
            cut_in: 68,
            single_width: 0,
            single_width_cut_in: 0,
            auto_flip: true,
            min_distance: 64,
            scan_ctrl: 0,
            scan_type: 0,
            inst_ctrl: 0,
            max_steps: 100_000,
        })
    }

    /// Installs glyph points (font units) and contour ranges,
    /// resetting the graphics state the way a new glyph does:
    /// zones point at the glyph zone, reference points at 0,
    /// projection and freedom on the x axis, grid rounding.
    pub fn set_glyph_points13(
        &mut self,
        points: &[(i32, i32, bool)],
        contours: &[(usize, usize)],
    ) -> Round13Result<()> {
        for &(first, last) in contours {
            if first > last || last >= points.len() {
                return Err(err_hint("contour range outside glyph points"));
            }
        }
        let conv = |v: i32| (v as i64 * self.ppem as i64 * 64 / self.upem as i64) as i32;
        let pts: Vec<HintPoint13> = points
            .iter()
            .map(|&(x, y, on)| HintPoint13 {
                x: conv(x),
                y: conv(y),
                on_curve: on,
            })
            .collect();
        let n = pts.len();
        self.zones[1] = HintZone13 {
            orig: pts.clone(),
            cur: pts,
            touched_x: vec![false; n],
            touched_y: vec![false; n],
            contours: contours.to_vec(),
        };
        self.proj = (16384, 0);
        self.free = (16384, 0);
        self.rp0 = 0;
        self.rp1 = 0;
        self.rp2 = 0;
        self.zp0 = 1;
        self.zp1 = 1;
        self.zp2 = 1;
        self.round_state = RoundState13::grid13();
        self.loop_count = 1;
        self.delta_base = 9;
        self.delta_shift = 3;
        self.cut_in = 68;
        self.single_width = 0;
        self.single_width_cut_in = 0;
        self.auto_flip = true;
        self.min_distance = 64;
        Ok(())
    }

    pub fn point13(&self, zone: usize, idx: usize) -> Round13Result<(i32, i32)> {
        let z = self
            .zones
            .get(zone)
            .ok_or_else(|| err_hint("zone out of range"))?;
        let p = z
            .cur
            .get(idx)
            .ok_or_else(|| err_hint("point index out of range"))?;
        Ok((p.x, p.y))
    }

    pub fn cvt13(&self, idx: usize) -> Round13Result<i32> {
        self.cvt
            .get(idx)
            .copied()
            .ok_or_else(|| err_hint("cvt index out of range"))
    }

    /// Rounds a value under the current rounding state.
    pub fn round_value13(&self, v: i32) -> i32 {
        if !self.round_state.active {
            return v;
        }
        super_round13(
            v,
            self.round_state.period,
            self.round_state.phase,
            self.round_state.threshold,
        )
    }

    fn push13(&mut self, v: i32) -> Round13Result<()> {
        if self.stack.len() >= MAX_STACK13 {
            return Err(err_hint("stack overflow"));
        }
        self.stack.push(v);
        Ok(())
    }

    fn pop13(&mut self) -> Round13Result<i32> {
        self.stack.pop().ok_or_else(|| err_hint("stack underflow"))
    }

    fn pop_point13(&mut self) -> Round13Result<usize> {
        let v = self.pop13()?;
        if v < 0 {
            return Err(err_hint("negative point number"));
        }
        Ok(v as usize)
    }

    fn zone13(&self, z: usize) -> Round13Result<&HintZone13> {
        self.zones
            .get(z)
            .ok_or_else(|| err_hint("zone out of range"))
    }

    fn cur_point13(&self, zone: usize, idx: usize) -> Round13Result<HintPoint13> {
        self.zone13(zone)?
            .cur
            .get(idx)
            .copied()
            .ok_or_else(|| err_hint("point index out of range"))
    }

    fn orig_point13(&self, zone: usize, idx: usize) -> Round13Result<HintPoint13> {
        self.zone13(zone)?
            .orig
            .get(idx)
            .copied()
            .ok_or_else(|| err_hint("point index out of range"))
    }

    /// Projects a coordinate pair onto the projection vector.
    fn project13(&self, x: i32, y: i32) -> i32 {
        ((x as i64 * self.proj.0 as i64 + y as i64 * self.proj.1 as i64) >> 14) as i32
    }

    fn proj_cur13(&self, zone: usize, idx: usize) -> Round13Result<i32> {
        let p = self.cur_point13(zone, idx)?;
        Ok(self.project13(p.x, p.y))
    }

    fn proj_orig13(&self, zone: usize, idx: usize) -> Round13Result<i32> {
        let p = self.orig_point13(zone, idx)?;
        Ok(self.project13(p.x, p.y))
    }

    /// Moves a point along the freedom vector so its projection
    /// changes by `amount`. When the freedom vector is
    /// perpendicular to the projection vector the point cannot
    /// move and the instruction refuses.
    fn move_by_proj13(
        &mut self,
        zone: usize,
        idx: usize,
        amount: i32,
    ) -> Round13Result<()> {
        if amount == 0 {
            self.touch13(zone, idx)?;
            return Ok(());
        }
        let dot = (self.free.0 as i64 * self.proj.0 as i64
            + self.free.1 as i64 * self.proj.1 as i64)
            >> 14;
        if dot == 0 {
            return Err(err_hint(
                "freedom vector perpendicular to projection vector",
            ));
        }
        let scale = amount as i64 * 16384 / dot;
        let dx = (self.free.0 as i64 * scale >> 14) as i32;
        let dy = (self.free.1 as i64 * scale >> 14) as i32;
        let z = &mut self.zones[zone];
        let p = z
            .cur
            .get_mut(idx)
            .ok_or_else(|| err_hint("point index out of range"))?;
        p.x += dx;
        p.y += dy;
        self.touch13(zone, idx)?;
        Ok(())
    }

    fn touch13(&mut self, zone: usize, idx: usize) -> Round13Result<()> {
        let (px, py) = (self.proj.0, self.proj.1);
        let z = &mut self.zones[zone];
        if idx >= z.cur.len() {
            return Err(err_hint("point index out of range"));
        }
        if px != 0 {
            z.touched_x[idx] = true;
        }
        if py != 0 {
            z.touched_y[idx] = true;
        }
        Ok(())
    }

    /// Moves point `idx` in `zone` so its projection becomes
    /// `target`.
    fn move_to_proj13(
        &mut self,
        zone: usize,
        idx: usize,
        target: i32,
    ) -> Round13Result<()> {
        let cur = self.proj_cur13(zone, idx)?;
        self.move_by_proj13(zone, idx, target - cur)
    }

    fn set_axis13(&mut self, x_axis: bool, proj: bool, free: bool) {
        let v = if x_axis { (16384, 0) } else { (0, 16384) };
        if proj {
            self.proj = v;
        }
        if free {
            self.free = v;
        }
    }

    fn vector_from_points13(
        &self,
        p1: usize,
        p2: usize,
        perpendicular: bool,
    ) -> Round13Result<(i32, i32)> {
        let a = self.cur_point13(self.zp1, p1)?;
        let b = self.cur_point13(self.zp2, p2)?;
        let (mut dx, mut dy) = (b.x - a.x, b.y - a.y);
        if perpendicular {
            std::mem::swap(&mut dx, &mut dy);
            dx = -dx;
        }
        let len = ((dx as f64).hypot(dy as f64)).round() as i64;
        if len == 0 {
            return Err(err_hint("vector from coincident points"));
        }
        Ok((
            (dx as i64 * 16384 / len) as i32,
            (dy as i64 * 16384 / len) as i32,
        ))
    }

    /// Executes a hinting program. Returns the number of
    /// instructions executed. The step cap guards against
    /// runaway jumps.
    pub fn run13(&mut self, code: &[u8]) -> Round13Result<usize> {
        let mut steps = 0usize;
        self.exec13(code, 0, &mut steps)?;
        Ok(steps)
    }

    fn exec13(
        &mut self,
        code: &[u8],
        depth: usize,
        steps: &mut usize,
    ) -> Round13Result<()> {
        if depth > MAX_CALL_DEPTH13 {
            return Err(err_hint("call depth exceeded"));
        }
        let mut pc = 0usize;
        while pc < code.len() {
            *steps += 1;
            if *steps > self.max_steps {
                return Err(err_hint("step cap exceeded"));
            }
            let op = code[pc];
            pc += 1;
            match op {
                0x00 => self.set_axis13(false, true, true),
                0x01 => self.set_axis13(true, true, true),
                0x02 => self.set_axis13(false, true, false),
                0x03 => self.set_axis13(true, true, false),
                0x04 => self.set_axis13(false, false, true),
                0x05 => self.set_axis13(true, false, true),
                0x06 | 0x07 => {
                    let p2 = self.pop_point13()?;
                    let p1 = self.pop_point13()?;
                    self.proj = self.vector_from_points13(p1, p2, op == 0x07)?;
                }
                0x08 | 0x09 => {
                    let p2 = self.pop_point13()?;
                    let p1 = self.pop_point13()?;
                    self.free = self.vector_from_points13(p1, p2, op == 0x09)?;
                }
                0x0A => {
                    let y = self.pop13()?;
                    let x = self.pop13()?;
                    self.proj = (x, y);
                }
                0x0B => {
                    let y = self.pop13()?;
                    let x = self.pop13()?;
                    self.free = (x, y);
                }
                0x0C => {
                    self.push13(self.proj.0)?;
                    self.push13(self.proj.1)?;
                }
                0x0D => {
                    self.push13(self.free.0)?;
                    self.push13(self.free.1)?;
                }
                0x0E => self.free = self.proj,
                0x0F => self.isect13()?,
                0x10 => self.rp0 = self.pop_point13()?,
                0x11 => self.rp1 = self.pop_point13()?,
                0x12 => self.rp2 = self.pop_point13()?,
                0x13 => self.zp0 = self.pop_zone13()?,
                0x14 => self.zp1 = self.pop_zone13()?,
                0x15 => self.zp2 = self.pop_zone13()?,
                0x16 => {
                    let z = self.pop_zone13()?;
                    self.zp0 = z;
                    self.zp1 = z;
                    self.zp2 = z;
                }
                0x17 => {
                    let n = self.pop13()?;
                    if n <= 0 {
                        return Err(err_hint("loop count must be positive"));
                    }
                    self.loop_count = n as usize;
                }
                0x18 => self.round_state = RoundState13::grid13(),
                0x19 => {
                    self.round_state = RoundState13 {
                        period: 64,
                        phase: 32,
                        threshold: 32,
                        active: true,
                    }
                }
                0x3D => {
                    self.round_state = RoundState13 {
                        period: 32,
                        phase: 0,
                        threshold: 16,
                        active: true,
                    }
                }
                0x7C => {
                    self.round_state = RoundState13 {
                        period: 64,
                        phase: 0,
                        threshold: 1,
                        active: true,
                    }
                }
                0x7D => {
                    self.round_state = RoundState13 {
                        period: 64,
                        phase: 0,
                        threshold: 64,
                        active: true,
                    }
                }
                0x7A => self.round_state.active = false,
                0x76 | 0x77 => {
                    let sel = self.pop13()?;
                    self.round_state = sround_state13(sel, op == 0x77);
                }
                0x1A => self.min_distance = self.pop13()?,
                0x1C => {
                    let off = self.pop13()?;
                    pc = jump_target13(pc, off, code.len())?;
                }
                0x78 => {
                    let off = self.pop13()?;
                    let cond = self.pop13()?;
                    if cond != 0 {
                        pc = jump_target13(pc, off, code.len())?;
                    }
                }
                0x79 => {
                    let off = self.pop13()?;
                    let cond = self.pop13()?;
                    if cond == 0 {
                        pc = jump_target13(pc, off, code.len())?;
                    }
                }
                0x1D => self.cut_in = self.pop13()?,
                0x1E => self.single_width_cut_in = self.pop13()?,
                0x1F => self.single_width = self.pop13()?,
                0x20 => {
                    let v = *self
                        .stack
                        .last()
                        .ok_or_else(|| err_hint("stack underflow"))?;
                    self.push13(v)?;
                }
                0x21 => {
                    self.pop13()?;
                }
                0x22 => self.stack.clear(),
                0x23 => {
                    let a = self.pop13()?;
                    let b = self.pop13()?;
                    self.push13(a)?;
                    self.push13(b)?;
                }
                0x24 => {
                    let n = self.stack.len() as i32;
                    self.push13(n)?;
                }
                0x25 => {
                    let k = self.pop13()?;
                    if k < 1 || k as usize > self.stack.len() {
                        return Err(err_hint("cindex out of range"));
                    }
                    let v = self.stack[self.stack.len() - k as usize];
                    self.push13(v)?;
                }
                0x26 => {
                    let k = self.pop13()?;
                    if k < 1 || k as usize > self.stack.len() {
                        return Err(err_hint("mindex out of range"));
                    }
                    let idx = self.stack.len() - k as usize;
                    let v = self.stack.remove(idx);
                    self.push13(v)?;
                }
                0x8A => {
                    if self.stack.len() < 3 {
                        return Err(err_hint("roll needs three values"));
                    }
                    let n = self.stack.len();
                    let v = self.stack.remove(n - 3);
                    self.stack.push(v);
                }
                0x27 => {
                    let p2 = self.pop_point13()?;
                    let p1 = self.pop_point13()?;
                    let a = self.proj_cur13(self.zp1, p1)?;
                    let b = self.proj_cur13(self.zp2, p2)?;
                    let mid = (a + b) / 2;
                    self.move_to_proj13(self.zp1, p1, mid)?;
                    self.move_to_proj13(self.zp2, p2, mid)?;
                }
                0x29 => {
                    let p = self.pop_point13()?;
                    let z = &mut self.zones[self.zp0];
                    if p >= z.cur.len() {
                        return Err(err_hint("point index out of range"));
                    }
                    z.touched_x[p] = false;
                    z.touched_y[p] = false;
                }
                0x2A => {
                    let count = self.pop13()?;
                    let fnum = self.pop13()?;
                    if count < 0 || fnum < 0 {
                        return Err(err_hint("negative loopcall operand"));
                    }
                    for _ in 0..count {
                        self.call_function13(fnum as u32, depth, steps)?;
                    }
                }
                0x2B => {
                    let fnum = self.pop13()?;
                    if fnum < 0 {
                        return Err(err_hint("negative function number"));
                    }
                    self.call_function13(fnum as u32, depth, steps)?;
                }
                0x2C => {
                    let fnum = self.pop13()?;
                    if fnum < 0 {
                        return Err(err_hint("negative function number"));
                    }
                    let body = scan_to_endf13(code, &mut pc)?;
                    self.functions.insert(fnum as u32, body);
                }
                0x89 => {
                    let opc = self.pop13()?;
                    if !(0..=255).contains(&opc) {
                        return Err(err_hint("idef opcode out of range"));
                    }
                    let body = scan_to_endf13(code, &mut pc)?;
                    self.idefs.insert(opc as u8, body);
                }
                0x2D => return Err(err_hint("ENDF outside a definition")),
                0x2E | 0x2F => {
                    let p = self.pop_point13()?;
                    let mut target = self.proj_cur13(self.zp0, self.rp0)?;
                    if op == 0x2F {
                        target = self.round_value13(target);
                    }
                    self.move_to_proj13(self.zp0, p, target)?;
                    self.rp0 = p;
                    self.rp1 = p;
                }
                0x3E | 0x3F => {
                    let cvt_idx = self.pop13()?;
                    let p = self.pop_point13()?;
                    if cvt_idx < 0 {
                        return Err(err_hint("negative cvt index"));
                    }
                    let cvt_val = self.cvt13(cvt_idx as usize)?;
                    let orig = self.proj_orig13(self.zp0, p)?;
                    let mut target = if (cvt_val - orig).abs() > self.cut_in {
                        orig
                    } else {
                        cvt_val
                    };
                    if op == 0x3F {
                        target = self.round_value13(target);
                    }
                    self.move_to_proj13(self.zp0, p, target)?;
                    self.rp0 = p;
                    self.rp1 = p;
                }
                0xC0..=0xDF => self.mdrp13(op)?,
                0xE0..=0xFF => self.mirp13(op)?,
                0x3A | 0x3B => {
                    let dist = self.pop13()?;
                    let p = self.pop_point13()?;
                    let base = self.proj_cur13(self.zp0, self.rp0)?;
                    self.move_to_proj13(self.zp0, p, base + dist)?;
                    self.rp2 = p;
                    if op == 0x3B {
                        self.rp1 = self.rp0;
                        self.rp0 = p;
                    }
                }
                0x3C => {
                    let base = self.proj_cur13(self.zp0, self.rp0)?;
                    for _ in 0..self.loop_count {
                        let p = self.pop_point13()?;
                        self.move_to_proj13(self.zp0, p, base)?;
                    }
                    self.loop_count = 1;
                }
                0x32 | 0x33 => {
                    let (rz, rp) = if op == 0x33 {
                        (self.zp1, self.rp1)
                    } else {
                        (self.zp2, self.rp2)
                    };
                    let amount = self.proj_cur13(rz, rp)? - self.proj_orig13(rz, rp)?;
                    for _ in 0..self.loop_count {
                        let p = self.pop_point13()?;
                        self.move_by_proj13(self.zp0, p, amount)?;
                    }
                    self.loop_count = 1;
                }
                0x34 | 0x35 => {
                    let contour = self.pop13()?;
                    if contour < 0 {
                        return Err(err_hint("negative contour number"));
                    }
                    let (rz, rp) = if op == 0x35 {
                        (self.zp1, self.rp1)
                    } else {
                        (self.zp2, self.rp2)
                    };
                    let amount = self.proj_cur13(rz, rp)? - self.proj_orig13(rz, rp)?;
                    let (first, last) = *self
                        .zones[self.zp0]
                        .contours
                        .get(contour as usize)
                        .ok_or_else(|| err_hint("contour out of range"))?;
                    for p in first..=last {
                        self.move_by_proj13(self.zp0, p, amount)?;
                    }
                }
                0x36 | 0x37 => {
                    let zone = self.pop_zone13()?;
                    let (rz, rp) = if op == 0x37 {
                        (self.zp1, self.rp1)
                    } else {
                        (self.zp2, self.rp2)
                    };
                    let amount = self.proj_cur13(rz, rp)? - self.proj_orig13(rz, rp)?;
                    let n = self.zones[zone].cur.len();
                    for p in 0..n {
                        self.move_by_proj13(zone, p, amount)?;
                    }
                }
                0x38 => {
                    let amount = self.pop13()?;
                    for _ in 0..self.loop_count {
                        let p = self.pop_point13()?;
                        self.move_by_proj13(self.zp0, p, amount)?;
                    }
                    self.loop_count = 1;
                }
                0x39 => {
                    let o1 = self.proj_orig13(self.zp1, self.rp1)?;
                    let o2 = self.proj_orig13(self.zp2, self.rp2)?;
                    let c1 = self.proj_cur13(self.zp1, self.rp1)?;
                    let c2 = self.proj_cur13(self.zp2, self.rp2)?;
                    for _ in 0..self.loop_count {
                        let p = self.pop_point13()?;
                        let o = self.proj_orig13(self.zp0, p)?;
                        let target = interpolate13(o, o1, o2, c1, c2);
                        self.move_to_proj13(self.zp0, p, target)?;
                    }
                    self.loop_count = 1;
                }
                0x30 | 0x31 => self.iup13(op == 0x31)?,
                0x46 | 0x47 => {
                    let p = self.pop_point13()?;
                    let v = if op == 0x46 {
                        self.proj_cur13(self.zp0, p)?
                    } else {
                        self.proj_orig13(self.zp0, p)?
                    };
                    self.push13(v)?;
                }
                0x48 => {
                    let value = self.pop13()?;
                    let p = self.pop_point13()?;
                    self.move_to_proj13(self.zp0, p, value)?;
                }
                0x49 | 0x4A => {
                    let p2 = self.pop_point13()?;
                    let p1 = self.pop_point13()?;
                    let d = if op == 0x49 {
                        self.proj_cur13(self.zp1, p2)? - self.proj_cur13(self.zp0, p1)?
                    } else {
                        self.proj_orig13(self.zp1, p2)? - self.proj_orig13(self.zp0, p1)?
                    };
                    self.push13(d)?;
                }
                0x4B => self.push13(self.ppem)?,
                0x4C => self.push13(self.point_size)?,
                0x4D => self.auto_flip = true,
                0x4E => self.auto_flip = false,
                0x4F => {
                    self.pop13()?;
                }
                0x50 => self.cmp13(|a, b| a < b)?,
                0x51 => self.cmp13(|a, b| a <= b)?,
                0x52 => self.cmp13(|a, b| a > b)?,
                0x53 => self.cmp13(|a, b| a >= b)?,
                0x54 => self.cmp13(|a, b| a == b)?,
                0x55 => self.cmp13(|a, b| a != b)?,
                0x56 => {
                    let a = self.pop13()?;
                    self.push13(if (a >> 6) % 2 != 0 { 1 } else { 0 })?;
                }
                0x57 => {
                    let a = self.pop13()?;
                    self.push13(if (a >> 6) % 2 == 0 { 1 } else { 0 })?;
                }
                0x58 => {
                    let cond = self.pop13()?;
                    if cond == 0 {
                        skip_if_block13(code, &mut pc)?;
                    }
                }
                0x1B => skip_to_eif13(code, &mut pc)?,
                0x59 => {}
                0x5A => {
                    let b = self.pop13()?;
                    let a = self.pop13()?;
                    self.push13(if a != 0 && b != 0 { 1 } else { 0 })?;
                }
                0x5B => {
                    let b = self.pop13()?;
                    let a = self.pop13()?;
                    self.push13(if a != 0 || b != 0 { 1 } else { 0 })?;
                }
                0x5C => {
                    let a = self.pop13()?;
                    self.push13(if a == 0 { 1 } else { 0 })?;
                }
                0x5D | 0x71 | 0x72 => self.deltap13(op)?,
                0x73 | 0x74 | 0x75 => self.deltac13(op)?,
                0x5E => self.delta_base = self.pop13()?,
                0x5F => {
                    let s = self.pop13()?;
                    if !(0..=8).contains(&s) {
                        return Err(err_hint("delta shift out of range"));
                    }
                    self.delta_shift = s;
                }
                0x42 => {
                    let value = self.pop13()?;
                    let idx = self.pop13()?;
                    if idx < 0 {
                        return Err(err_hint("negative storage index"));
                    }
                    let idx = idx as usize;
                    if idx >= self.storage.len() {
                        self.storage.resize(idx + 1, 0);
                    }
                    self.storage[idx] = value;
                }
                0x43 => {
                    let idx = self.pop13()?;
                    if idx < 0 {
                        return Err(err_hint("negative storage index"));
                    }
                    let v = self
                        .storage
                        .get(idx as usize)
                        .copied()
                        .ok_or_else(|| err_hint("storage index out of range"))?;
                    self.push13(v)?;
                }
                0x44 => {
                    let value = self.pop13()?;
                    let idx = self.pop13()?;
                    if idx < 0 || idx as usize >= self.cvt.len() {
                        return Err(err_hint("cvt index out of range"));
                    }
                    self.cvt[idx as usize] = value;
                }
                0x70 => {
                    let value = self.pop13()?;
                    let idx = self.pop13()?;
                    if idx < 0 || idx as usize >= self.cvt.len() {
                        return Err(err_hint("cvt index out of range"));
                    }
                    self.cvt[idx as usize] =
                        (value as i64 * self.ppem as i64 * 64 / self.upem as i64) as i32;
                }
                0x45 => {
                    let idx = self.pop13()?;
                    if idx < 0 {
                        return Err(err_hint("negative cvt index"));
                    }
                    let v = self.cvt13(idx as usize)?;
                    self.push13(v)?;
                }
                0x60 => self.arith13(|a, b| a.wrapping_add(b))?,
                0x61 => self.arith13(|a, b| a.wrapping_sub(b))?,
                0x62 => {
                    let b = self.pop13()?;
                    let a = self.pop13()?;
                    if b == 0 {
                        return Err(err_hint("division by zero"));
                    }
                    self.push13(((a as i64) << 6) as i32 / b)?;
                }
                0x63 => {
                    let b = self.pop13()?;
                    let a = self.pop13()?;
                    self.push13(((a as i64 * b as i64) >> 6) as i32)?;
                }
                0x64 => {
                    let a = self.pop13()?;
                    self.push13(a.abs())?;
                }
                0x65 => {
                    let a = self.pop13()?;
                    self.push13(a.wrapping_neg())?;
                }
                0x66 => {
                    let a = self.pop13()?;
                    self.push13(round_down_grid13(a))?;
                }
                0x67 => {
                    let a = self.pop13()?;
                    self.push13(round_up_grid13(a))?;
                }
                0x68..=0x6B => {
                    let a = self.pop13()?;
                    let period = [64, 32, 128, 64][(op - 0x68) as usize];
                    let threshold = period / 2;
                    self.push13(super_round13(a, period, 0, threshold))?;
                }
                0x6C..=0x6F => {
                    let a = self.pop13()?;
                    self.push13(a)?;
                }
                0x8B => self.arith13(|a, b| a.max(b))?,
                0x8C => self.arith13(|a, b| a.min(b))?,
                0x88 => {
                    let sel = self.pop13()?;
                    let mut info = 0i32;
                    if sel & 1 != 0 {
                        info |= 35; // interpreter version
                    }
                    self.push13(info)?;
                }
                0x80 => {
                    for _ in 0..self.loop_count {
                        let p = self.pop_point13()?;
                        let z = &mut self.zones[self.zp0];
                        let pt = z
                            .cur
                            .get_mut(p)
                            .ok_or_else(|| err_hint("point index out of range"))?;
                        pt.on_curve = !pt.on_curve;
                    }
                    self.loop_count = 1;
                }
                0x81 | 0x82 => {
                    let hi = self.pop_point13()?;
                    let lo = self.pop_point13()?;
                    if lo > hi {
                        return Err(err_hint("flip range inverted"));
                    }
                    let z = &mut self.zones[self.zp0];
                    if hi >= z.cur.len() {
                        return Err(err_hint("point index out of range"));
                    }
                    for p in lo..=hi {
                        z.cur[p].on_curve = op == 0x81;
                    }
                }
                0x85 => self.scan_ctrl = self.pop13()?,
                0x8D => self.scan_type = self.pop13()?,
                0x8E => {
                    let value = self.pop13()?;
                    let _selector = self.pop13()?;
                    self.inst_ctrl = value;
                }
                0x7E => {
                    self.pop13()?;
                }
                0x7F => {
                    self.pop13()?;
                }
                0x91 => self.push13(0)?,
                0x92 => {
                    self.pop13()?;
                    self.push13(0)?;
                }
                0x40 => {
                    let n = *code
                        .get(pc)
                        .ok_or_else(|| err_hint("truncated NPUSHB"))?;
                    pc += 1;
                    for i in 0..n as usize {
                        let b = *code
                            .get(pc + i)
                            .ok_or_else(|| err_hint("truncated NPUSHB"))?;
                        self.push13(b as i32)?;
                    }
                    pc += n as usize;
                }
                0x41 => {
                    let n = *code
                        .get(pc)
                        .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                    pc += 1;
                    for i in 0..n as usize {
                        let hi = *code
                            .get(pc + 2 * i)
                            .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                        let lo = *code
                            .get(pc + 2 * i + 1)
                            .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                        self.push13(i16::from_be_bytes([hi, lo]) as i32)?;
                    }
                    pc += 2 * n as usize;
                }
                0xB0..=0xB7 => {
                    let n = (op - 0xB0 + 1) as usize;
                    for i in 0..n {
                        let b = *code
                            .get(pc + i)
                            .ok_or_else(|| err_hint("truncated PUSHB"))?;
                        self.push13(b as i32)?;
                    }
                    pc += n;
                }
                0xB8..=0xBF => {
                    let n = (op - 0xB8 + 1) as usize;
                    for i in 0..n {
                        let hi = *code
                            .get(pc + 2 * i)
                            .ok_or_else(|| err_hint("truncated PUSHW"))?;
                        let lo = *code
                            .get(pc + 2 * i + 1)
                            .ok_or_else(|| err_hint("truncated PUSHW"))?;
                        self.push13(i16::from_be_bytes([hi, lo]) as i32)?;
                    }
                    pc += 2 * n;
                }
                other => {
                    if let Some(body) = self.idefs.get(&other).cloned() {
                        self.exec13(&body, depth + 1, steps)?;
                    } else {
                        return Err(err_hint(&format!(
                            "unknown opcode 0x{other:02X}"
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    fn pop_zone13(&mut self) -> Round13Result<usize> {
        let z = self.pop13()?;
        if !(0..=1).contains(&z) {
            return Err(err_hint("zone must be 0 or 1"));
        }
        Ok(z as usize)
    }

    fn call_function13(
        &mut self,
        fnum: u32,
        depth: usize,
        steps: &mut usize,
    ) -> Round13Result<()> {
        let body = self
            .functions
            .get(&fnum)
            .cloned()
            .ok_or_else(|| err_hint("call to undefined function"))?;
        self.exec13(&body, depth + 1, steps)
    }

    fn cmp13(&mut self, f: impl Fn(i32, i32) -> bool) -> Round13Result<()> {
        let b = self.pop13()?;
        let a = self.pop13()?;
        self.push13(if f(a, b) { 1 } else { 0 })
    }

    fn arith13(&mut self, f: impl Fn(i32, i32) -> i32) -> Round13Result<()> {
        let b = self.pop13()?;
        let a = self.pop13()?;
        self.push13(f(a, b))
    }

    fn isect13(&mut self) -> Round13Result<()> {
        let p4 = self.pop_point13()?;
        let p3 = self.pop_point13()?;
        let p2 = self.pop_point13()?;
        let p1 = self.pop_point13()?;
        let p = self.pop_point13()?;
        let a = self.cur_point13(self.zp1, p1)?;
        let b = self.cur_point13(self.zp1, p2)?;
        let c = self.cur_point13(self.zp2, p3)?;
        let d = self.cur_point13(self.zp2, p4)?;
        let (x, y) = line_intersection13(a, b, c, d);
        let z = &mut self.zones[self.zp0];
        let pt = z
            .cur
            .get_mut(p)
            .ok_or_else(|| err_hint("point index out of range"))?;
        pt.x = x;
        pt.y = y;
        z.touched_x[p] = true;
        z.touched_y[p] = true;
        Ok(())
    }

    /// MDRP: move point relative to a reference point using the
    /// original distance. Flag bits: 0x01 round, 0x02 minimum
    /// distance, 0x04 reference is rp0 (else rp1), 0x10 single
    /// width. After the move rp2 takes the point, rp1 takes the
    /// old rp0, and rp0 takes the point.
    fn mdrp13(&mut self, op: u8) -> Round13Result<()> {
        let p = self.pop_point13()?;
        let use_rp0 = op & 0x04 != 0;
        let (rz, rp) = if use_rp0 {
            (self.zp0, self.rp0)
        } else {
            (self.zp1, self.rp1)
        };
        let orig_dist =
            self.proj_orig13(self.zp0, p)? - self.proj_orig13(rz, rp)?;
        let mut dist = orig_dist;
        if op & 0x10 != 0
            && (dist.abs() - self.single_width.abs()).abs()
                <= self.single_width_cut_in
        {
            dist = if dist < 0 {
                -self.single_width.abs()
            } else {
                self.single_width.abs()
            };
        }
        if op & 0x01 != 0 {
            dist = self.round_value13(dist);
        }
        if op & 0x02 != 0 && dist.abs() < self.min_distance {
            dist = if dist < 0 {
                -self.min_distance
            } else {
                self.min_distance
            };
        }
        let base = self.proj_cur13(rz, rp)?;
        self.move_to_proj13(self.zp0, p, base + dist)?;
        self.rp2 = p;
        self.rp1 = self.rp0;
        self.rp0 = p;
        Ok(())
    }

    /// MIRP: move point to a CVT distance from a reference
    /// point. Same flag layout as MDRP; the control value
    /// cut-in falls back to the original distance when the CVT
    /// value is too far from it.
    fn mirp13(&mut self, op: u8) -> Round13Result<()> {
        let cvt_idx = self.pop13()?;
        let p = self.pop_point13()?;
        if cvt_idx < 0 {
            return Err(err_hint("negative cvt index"));
        }
        let use_rp0 = op & 0x04 != 0;
        let (rz, rp) = if use_rp0 {
            (self.zp0, self.rp0)
        } else {
            (self.zp1, self.rp1)
        };
        let cvt_val = self.cvt13(cvt_idx as usize)?;
        let orig_dist =
            self.proj_orig13(self.zp0, p)? - self.proj_orig13(rz, rp)?;
        let mut dist = if (cvt_val - orig_dist).abs() > self.cut_in {
            orig_dist
        } else {
            cvt_val
        };
        if op & 0x10 != 0
            && (dist.abs() - self.single_width.abs()).abs()
                <= self.single_width_cut_in
        {
            dist = if dist < 0 {
                -self.single_width.abs()
            } else {
                self.single_width.abs()
            };
        }
        if op & 0x01 != 0 {
            dist = self.round_value13(dist);
        }
        if op & 0x02 != 0 && dist.abs() < self.min_distance {
            dist = if dist < 0 {
                -self.min_distance
            } else {
                self.min_distance
            };
        }
        let base = self.proj_cur13(rz, rp)?;
        self.move_to_proj13(self.zp0, p, base + dist)?;
        self.rp2 = p;
        self.rp1 = self.rp0;
        self.rp0 = p;
        Ok(())
    }

    fn delta_amount13(&self, arg: i32) -> Option<i32> {
        let ppem_sel = (arg >> 4) & 0xF;
        let mag_sel = arg & 0xF;
        if self.ppem != self.delta_base + ppem_sel {
            return None;
        }
        let steps = [ -8, -7, -6, -5, -4, -3, -2, -1, 1, 2, 3, 4, 5, 6, 7, 8 ];
        let step = steps[mag_sel as usize];
        Some(step * (64 >> self.delta_shift))
    }

    fn deltap13(&mut self, op: u8) -> Round13Result<()> {
        let count = self.pop13()?;
        if count < 0 {
            return Err(err_hint("negative delta count"));
        }
        let ppem_offset = match op {
            0x5D => 0,
            0x71 => 16,
            _ => 32,
        };
        for _ in 0..count {
            let arg = self.pop13()?;
            let p = self.pop_point13()?;
            let adjusted = arg + (ppem_offset << 4);
            if let Some(amount) = self.delta_amount13(adjusted) {
                self.move_by_proj13(self.zp0, p, amount)?;
            }
        }
        Ok(())
    }

    fn deltac13(&mut self, op: u8) -> Round13Result<()> {
        let count = self.pop13()?;
        if count < 0 {
            return Err(err_hint("negative delta count"));
        }
        let ppem_offset = match op {
            0x73 => 0,
            0x74 => 16,
            _ => 32,
        };
        for _ in 0..count {
            let arg = self.pop13()?;
            let idx = self.pop13()?;
            if idx < 0 || idx as usize >= self.cvt.len() {
                return Err(err_hint("cvt index out of range"));
            }
            let adjusted = arg + (ppem_offset << 4);
            if let Some(amount) = self.delta_amount13(adjusted) {
                self.cvt[idx as usize] += amount;
            }
        }
        Ok(())
    }

    /// IUP: interpolate untouched glyph points along one axis
    /// between touched neighbors, wrapping around contours.
    fn iup13(&mut self, x_axis: bool) -> Round13Result<()> {
        let contours = self.zones[1].contours.clone();
        for (first, last) in contours {
            let n = last - first + 1;
            if n == 0 {
                continue;
            }
            let touched: Vec<bool> = (first..=last)
                .map(|i| {
                    if x_axis {
                        self.zones[1].touched_x[i]
                    } else {
                        self.zones[1].touched_y[i]
                    }
                })
                .collect();
            if touched.iter().all(|&t| !t) {
                continue;
            }
            for k in 0..n {
                if touched[k] {
                    continue;
                }
                // Find previous and next touched points cyclically.
                let mut prev = None;
                let mut next = None;
                for d in 1..=n {
                    if prev.is_none() && touched[(k + n - d) % n] {
                        prev = Some((k + n - d) % n);
                    }
                    if next.is_none() && touched[(k + d) % n] {
                        next = Some((k + d) % n);
                    }
                    if prev.is_some() && next.is_some() {
                        break;
                    }
                }
                let (pi, ni) = (prev.unwrap(), next.unwrap());
                let coord = |zone: &HintZone13, i: usize, orig: bool| {
                    let p = if orig { zone.orig[i] } else { zone.cur[i] };
                    if x_axis { p.x } else { p.y }
                };
                let z = &self.zones[1];
                let o = coord(z, first + k, true);
                let o1 = coord(z, first + pi, true);
                let o2 = coord(z, first + ni, true);
                let c1 = coord(z, first + pi, false);
                let c2 = coord(z, first + ni, false);
                let target = interpolate13(o, o1, o2, c1, c2);
                let z = &mut self.zones[1];
                if x_axis {
                    z.cur[first + k].x = target;
                } else {
                    z.cur[first + k].y = target;
                }
            }
        }
        Ok(())
    }
}

/// Linear interpolation of `o` between anchors: below the low
/// anchor the point shifts with it, above the high anchor it
/// shifts with that one, between them it scales.
pub fn interpolate13(o: i32, o1: i32, o2: i32, c1: i32, c2: i32) -> i32 {
    let (lo_o, hi_o, lo_c, hi_c) = if o1 <= o2 {
        (o1, o2, c1, c2)
    } else {
        (o2, o1, c2, c1)
    };
    if o <= lo_o {
        return o + (lo_c - lo_o);
    }
    if o >= hi_o {
        return o + (hi_c - hi_o);
    }
    if hi_o == lo_o {
        return lo_c;
    }
    let num = (o - lo_o) as i64 * (hi_c - lo_c) as i64;
    lo_c + (num / (hi_o - lo_o) as i64) as i32
}

fn line_intersection13(
    a: HintPoint13,
    b: HintPoint13,
    c: HintPoint13,
    d: HintPoint13,
) -> (i32, i32) {
    let (x1, y1) = (a.x as f64, a.y as f64);
    let (x2, y2) = (b.x as f64, b.y as f64);
    let (x3, y3) = (c.x as f64, c.y as f64);
    let (x4, y4) = (d.x as f64, d.y as f64);
    let denom = (x1 - x2) * (y3 - y4) - (y1 - y2) * (x3 - x4);
    if denom.abs() < f64::EPSILON {
        // Parallel lines: midpoint of the two segment midpoints.
        return (
            ((x1 + x2 + x3 + x4) / 4.0).round() as i32,
            ((y1 + y2 + y3 + y4) / 4.0).round() as i32,
        );
    }
    let t = ((x1 - x3) * (y3 - y4) - (y1 - y3) * (x3 - x4)) / denom;
    (
        (x1 + t * (x2 - x1)).round() as i32,
        (y1 + t * (y2 - y1)).round() as i32,
    )
}

fn sround_state13(sel: i32, is45: bool) -> RoundState13 {
    let period_sel = (sel >> 6) & 0x3;
    let mut period = [32, 64, 128, 64][period_sel as usize];
    if is45 {
        // 45-degree rounding scales the period by sqrt(2).
        period = (period as i64 * 46341 / 32768) as i32;
    }
    let phase_sel = (sel >> 4) & 0x3;
    let phase = period * phase_sel / 4;
    let threshold = period * ((sel & 0xF) + 1) / 16;
    RoundState13 {
        period,
        phase,
        threshold,
        active: true,
    }
}

fn jump_target13(pc: usize, off: i32, len: usize) -> Round13Result<usize> {
    let target = pc as i64 + off as i64;
    if target < 0 || target > len as i64 {
        return Err(err_hint("jump target out of range"));
    }
    Ok(target as usize)
}

/// Scans from `pc` to the matching ENDF, returning the body
/// bytes and leaving `pc` just past ENDF. Nested FDEF/IDEF
/// bodies are skipped as units.
fn scan_to_endf13(code: &[u8], pc: &mut usize) -> Round13Result<Vec<u8>> {
    let start = *pc;
    let mut depth = 1usize;
    let mut i = start;
    while i < code.len() {
        match code[i] {
            0x2C | 0x89 => {
                depth += 1;
                i += 1;
            }
            0x2D => {
                depth -= 1;
                if depth == 0 {
                    let body = code[start..i].to_vec();
                    *pc = i + 1;
                    return Ok(body);
                }
                i += 1;
            }
            0x40 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHB"))?;
                i += 2 + n as usize;
            }
            0x41 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                i += 2 + 2 * n as usize;
            }
            0xB0..=0xB7 => i += 1 + (code[i] - 0xB0 + 1) as usize,
            0xB8..=0xBF => i += 1 + 2 * (code[i] - 0xB8 + 1) as usize,
            _ => i += 1,
        }
    }
    Err(err_hint("definition without ENDF"))
}

/// Skips the rest of an IF block whose condition was false:
/// advances to just past the matching ELSE, or past EIF when
/// there is no ELSE.
fn skip_if_block13(code: &[u8], pc: &mut usize) -> Round13Result<()> {
    let mut depth = 1usize;
    let mut i = *pc;
    while i < code.len() {
        match code[i] {
            0x58 => depth += 1,
            0x1B if depth == 1 => {
                *pc = i + 1;
                return Ok(());
            }
            0x59 => {
                depth -= 1;
                if depth == 0 {
                    *pc = i + 1;
                    return Ok(());
                }
            }
            0x40 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHB"))?;
                i += 1 + n as usize;
            }
            0x41 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                i += 1 + 2 * n as usize;
            }
            0xB0..=0xB7 => i += (code[i] - 0xB0 + 1) as usize,
            0xB8..=0xBF => i += 2 * (code[i] - 0xB8 + 1) as usize,
            _ => {}
        }
        i += 1;
    }
    Err(err_hint("IF without EIF"))
}

/// Skips from an ELSE to just past the matching EIF.
fn skip_to_eif13(code: &[u8], pc: &mut usize) -> Round13Result<()> {
    let mut depth = 1usize;
    let mut i = *pc;
    while i < code.len() {
        match code[i] {
            0x58 => depth += 1,
            0x59 => {
                depth -= 1;
                if depth == 0 {
                    *pc = i + 1;
                    return Ok(());
                }
            }
            0x40 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHB"))?;
                i += 1 + n as usize;
            }
            0x41 => {
                let n = *code
                    .get(i + 1)
                    .ok_or_else(|| err_hint("truncated NPUSHW"))?;
                i += 1 + 2 * n as usize;
            }
            0xB0..=0xB7 => i += (code[i] - 0xB0 + 1) as usize,
            0xB8..=0xBF => i += 2 * (code[i] - 0xB8 + 1) as usize,
            _ => {}
        }
        i += 1;
    }
    Err(err_hint("ELSE without EIF"))
}

// ---------------------------------------------------------------------
// PNG Adam7 interlace pass ordering
// ---------------------------------------------------------------------

/// One Adam7 pass: pixels start at (x_start, y_start) and step
/// by (x_step, y_step); width/height count the pixels the pass
/// carries for a given image size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adam7Pass13 {
    pub pass: usize,
    pub x_start: u32,
    pub y_start: u32,
    pub x_step: u32,
    pub y_step: u32,
    pub width: u32,
    pub height: u32,
}

const ADAM7_13: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

fn pass_extent13(size: u32, start: u32, step: u32) -> u32 {
    if size <= start {
        0
    } else {
        (size - start + step - 1) / step
    }
}

/// The seven Adam7 passes for an image, with empty passes
/// (zero width or height) omitted, as PNG encoders emit them.
pub fn adam7_passes13(width: u32, height: u32) -> Round13Result<Vec<Adam7Pass13>> {
    if width == 0 || height == 0 {
        return Err(err_int("image dimensions must be positive"));
    }
    let mut out = Vec::new();
    for (i, &(xs, ys, xstep, ystep)) in ADAM7_13.iter().enumerate() {
        let w = pass_extent13(width, xs, xstep);
        let h = pass_extent13(height, ys, ystep);
        if w > 0 && h > 0 {
            out.push(Adam7Pass13 {
                pass: i + 1,
                x_start: xs,
                y_start: ys,
                x_step: xstep,
                y_step: ystep,
                width: w,
                height: h,
            });
        }
    }
    Ok(out)
}

/// Which pass carries pixel (x, y), and where it sits inside
/// that pass as (pass, row_in_pass, col_in_pass).
pub fn adam7_locate13(
    width: u32,
    height: u32,
    x: u32,
    y: u32,
) -> Round13Result<(usize, u32, u32)> {
    if x >= width || y >= height {
        return Err(err_int("pixel outside image"));
    }
    for (i, &(xs, ys, xstep, ystep)) in ADAM7_13.iter().enumerate() {
        if x >= xs && (x - xs) % xstep == 0 && y >= ys && (y - ys) % ystep == 0 {
            return Ok((i + 1, (y - ys) / ystep, (x - xs) / xstep));
        }
    }
    Err(err_int("pixel not covered by any pass"))
}

/// The inverse of `adam7_locate13`: the image pixel at a pass
/// position.
pub fn adam7_pixel13(
    width: u32,
    height: u32,
    pass: usize,
    row: u32,
    col: u32,
) -> Round13Result<(u32, u32)> {
    if !(1..=7).contains(&pass) {
        return Err(err_int("pass must be 1..=7"));
    }
    let (xs, ys, xstep, ystep) = ADAM7_13[pass - 1];
    let x = xs + col * xstep;
    let y = ys + row * ystep;
    if x >= width || y >= height {
        return Err(err_int("pass position outside image"));
    }
    Ok((x, y))
}

/// Bytes per row for one pass at the given bit depth and
/// channel count, including the filter byte. Sub-byte pixels
/// pack into whole bytes, rounding up.
pub fn adam7_row_bytes13(
    pass_width: u32,
    bit_depth: u32,
    channels: u32,
) -> Round13Result<u64> {
    if !matches!(bit_depth, 1 | 2 | 4 | 8 | 16) {
        return Err(err_int("bit depth must be 1, 2, 4, 8, or 16"));
    }
    if !matches!(channels, 1 | 2 | 3 | 4) {
        return Err(err_int("channels must be 1..=4"));
    }
    if bit_depth < 8 && channels != 1 {
        return Err(err_int("sub-byte depths are grayscale only"));
    }
    let bits = pass_width as u64 * bit_depth as u64 * channels as u64;
    Ok(bits.div_ceil(8) + 1)
}

/// Total raw (pre-compression) interlaced data size: every
/// pass row carries one filter byte plus its packed pixels.
pub fn adam7_raw_size13(
    width: u32,
    height: u32,
    bit_depth: u32,
    channels: u32,
) -> Round13Result<u64> {
    let passes = adam7_passes13(width, height)?;
    let mut total = 0u64;
    for p in &passes {
        total += adam7_row_bytes13(p.width, bit_depth, channels)? * p.height as u64;
    }
    Ok(total)
}

/// The order pixels arrive in an interlaced stream, as
/// (pass, x, y) triples: pass by pass, row by row within a
/// pass, left to right within a row.
pub fn adam7_stream_order13(
    width: u32,
    height: u32,
) -> Round13Result<Vec<(usize, u32, u32)>> {
    let passes = adam7_passes13(width, height)?;
    let mut out = Vec::with_capacity(width as usize * height as usize);
    for p in &passes {
        for row in 0..p.height {
            for col in 0..p.width {
                out.push((
                    p.pass,
                    p.x_start + col * p.x_step,
                    p.y_start + row * p.y_step,
                ));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------
// Gradient color stop interpolation in CIE Lab space
// ---------------------------------------------------------------------

/// An sRGB color with components in 0..=1 (gamma-encoded).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Srgb13 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// A CIE L*a*b* color (D65 illuminant).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab13 {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

fn srgb_to_linear13(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb13(c: f64) -> f64 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn lab_f13(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA * DELTA * DELTA {
        t.cbrt()
    } else {
        t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
    }
}

fn lab_f_inv13(t: f64) -> f64 {
    const DELTA: f64 = 6.0 / 29.0;
    if t > DELTA {
        t * t * t
    } else {
        3.0 * DELTA * DELTA * (t - 4.0 / 29.0)
    }
}

/// Converts sRGB to CIE Lab under D65.
pub fn srgb_to_lab13(c: Srgb13) -> Lab13 {
    let r = srgb_to_linear13(c.r);
    let g = srgb_to_linear13(c.g);
    let b = srgb_to_linear13(c.b);
    // Linear sRGB to XYZ (D65).
    let x = r * 0.4124564 + g * 0.3575761 + b * 0.1804375;
    let y = r * 0.2126729 + g * 0.7151522 + b * 0.0721750;
    let z = r * 0.0193339 + g * 0.1191920 + b * 0.9503041;
    // D65 white point.
    let fx = lab_f13(x / 0.95047);
    let fy = lab_f13(y / 1.0);
    let fz = lab_f13(z / 1.08883);
    Lab13 {
        l: 116.0 * fy - 16.0,
        a: 500.0 * (fx - fy),
        b: 200.0 * (fy - fz),
    }
}

/// Converts CIE Lab (D65) back to sRGB, clamping each
/// component into 0..=1. The flag reports whether clamping
/// changed the color (out of gamut).
pub fn lab_to_srgb13(lab: Lab13) -> (Srgb13, bool) {
    let fy = (lab.l + 16.0) / 116.0;
    let fx = fy + lab.a / 500.0;
    let fz = fy - lab.b / 200.0;
    let x = lab_f_inv13(fx) * 0.95047;
    let y = lab_f_inv13(fy) * 1.0;
    let z = lab_f_inv13(fz) * 1.08883;
    // XYZ to linear sRGB.
    let r = x * 3.2404542 - y * 1.5371385 - z * 0.4985314;
    let g = -x * 0.9692660 + y * 1.8760108 + z * 0.0415560;
    let b = x * 0.0556434 - y * 0.2040259 + z * 1.0572252;
    let mut clamped = false;
    let mut enc = |v: f64| {
        let e = linear_to_srgb13(v);
        // A component within epsilon of the boundary counts as
        // in gamut; the conversion matrices are not exact.
        if !(-0.0001..=1.0001).contains(&e) {
            clamped = true;
        }
        e.clamp(0.0, 1.0)
    };
    (
        Srgb13 {
            r: enc(r),
            g: enc(g),
            b: enc(b),
        },
        clamped,
    )
}

/// CIE76 color difference (Euclidean distance in Lab).
pub fn lab_delta_e13(a: Lab13, b: Lab13) -> f64 {
    let dl = a.l - b.l;
    let da = a.a - b.a;
    let db = a.b - b.b;
    (dl * dl + da * da + db * db).sqrt()
}

/// A gradient whose stops interpolate in Lab space, so equal
/// parameter steps produce roughly equal perceptual steps.
#[derive(Debug, Clone, PartialEq)]
pub struct GradientLab13 {
    /// (offset, color) pairs, offsets ascending in 0..=1.
    pub stops: Vec<(f64, Srgb13)>,
}

impl GradientLab13 {
    pub fn new13(stops: Vec<(f64, Srgb13)>) -> Round13Result<Self> {
        if stops.len() < 2 {
            return Err(err_grad("gradient needs at least two stops"));
        }
        for (i, &(off, c)) in stops.iter().enumerate() {
            if !off.is_finite() || !(0.0..=1.0).contains(&off) {
                return Err(err_grad("stop offset outside 0..=1"));
            }
            if ![c.r, c.g, c.b]
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                return Err(err_grad("stop color outside 0..=1"));
            }
            if i > 0 && off < stops[i - 1].0 {
                return Err(err_grad("stop offsets must not decrease"));
            }
        }
        Ok(GradientLab13 { stops })
    }

    fn segment13(&self, t: f64) -> (usize, f64) {
        let t = t.clamp(0.0, 1.0);
        // At a hard edge (duplicate offsets) the later stop wins.
        let mut i = 0;
        while i + 1 < self.stops.len() && self.stops[i + 1].0 <= t {
            i += 1;
        }
        if i + 1 >= self.stops.len() {
            return (self.stops.len() - 2, 1.0);
        }
        let (o0, _) = self.stops[i];
        let (o1, _) = self.stops[i + 1];
        if o1 <= o0 {
            return (i, 1.0);
        }
        (i, (t - o0) / (o1 - o0))
    }

    /// Samples the gradient at `t`, interpolating in Lab space.
    /// The flag reports out-of-gamut clamping.
    pub fn sample13(&self, t: f64) -> (Srgb13, bool) {
        let (i, f) = self.segment13(t);
        let a = srgb_to_lab13(self.stops[i].1);
        let b = srgb_to_lab13(self.stops[i + 1].1);
        let lab = Lab13 {
            l: a.l + (b.l - a.l) * f,
            a: a.a + (b.a - a.a) * f,
            b: a.b + (b.b - a.b) * f,
        };
        lab_to_srgb13(lab)
    }

    /// Samples with plain sRGB interpolation, for comparison.
    pub fn sample_srgb13(&self, t: f64) -> Srgb13 {
        let (i, f) = self.segment13(t);
        let a = self.stops[i].1;
        let b = self.stops[i + 1].1;
        Srgb13 {
            r: a.r + (b.r - a.r) * f,
            g: a.g + (b.g - a.g) * f,
            b: a.b + (b.b - a.b) * f,
        }
    }

    /// The Lab-space color at `t` before gamut clamping.
    pub fn sample_lab13(&self, t: f64) -> Lab13 {
        let (i, f) = self.segment13(t);
        let a = srgb_to_lab13(self.stops[i].1);
        let b = srgb_to_lab13(self.stops[i + 1].1);
        Lab13 {
            l: a.l + (b.l - a.l) * f,
            a: a.a + (b.a - a.a) * f,
            b: a.b + (b.b - a.b) * f,
        }
    }

    /// The largest perceptual step between `n` evenly spaced
    /// samples, a smoothness measure: Lab interpolation keeps
    /// this near the mean step, sRGB interpolation does not.
    pub fn max_step13(&self, n: usize) -> f64 {
        if n < 2 {
            return 0.0;
        }
        let mut worst = 0.0f64;
        let mut prev = self.sample_lab13(0.0);
        for i in 1..n {
            let t = i as f64 / (n - 1) as f64;
            let cur = self.sample_lab13(t);
            worst = worst.max(lab_delta_e13(prev, cur));
            prev = cur;
        }
        worst
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Annotations ------------------------------------------------

    #[test]
    fn square_appearance_expands_bbox_and_paints() {
        let mut a = Annotation13::new(AnnotSubtype13::Square, [10.0, 10.0, 110.0, 60.0]);
        a.border_width = 2.0;
        a.fill = Some([1.0, 0.0, 0.0]);
        a.stroke = Some([0.0, 0.0, 0.0]);
        a.opacity = 0.5;
        let app = generate_appearance13(&a).unwrap();
        assert_eq!(app.bbox, [9.0, 9.0, 111.0, 61.0]);
        assert!(app.stream.contains("1 0 0 rg"));
        assert!(app.stream.contains("0 0 0 RG"));
        assert!(app.stream.contains("2 w"));
        assert!(app.stream.contains("1 1 100 50 re"));
        assert!(app.stream.contains("\nB\n"));
        assert!(app.stream.contains("/GS13 gs"));
        assert_eq!(app.ext_gstates, vec![("GS13".to_string(), 0.5)]);
        assert!(app.stream.starts_with("q\n"));
        assert!(app.stream.ends_with("\nQ"));
    }

    #[test]
    fn circle_appearance_uses_bezier_ellipse() {
        let mut a = Annotation13::new(AnnotSubtype13::Circle, [0.0, 0.0, 100.0, 50.0]);
        a.border_width = 0.0;
        a.stroke = None;
        a.fill = Some([0.0, 0.0, 1.0]);
        let app = generate_appearance13(&a).unwrap();
        assert_eq!(app.bbox, [0.0, 0.0, 100.0, 50.0]);
        assert_eq!(app.stream.matches(" c").count(), 4);
        assert!(app.stream.contains("100 25 m"));
        assert!(app.stream.contains("\nh\n"));
        assert!(app.stream.contains("\nf\n"));
    }

    #[test]
    fn highlight_appearance_and_validation() {
        let mut a =
            Annotation13::new(AnnotSubtype13::Highlight, [10.0, 10.0, 110.0, 60.0]);
        a.fill = Some([1.0, 1.0, 0.0]);
        a.quadpoints = vec![10.0, 60.0, 110.0, 60.0, 10.0, 10.0, 110.0, 10.0];
        let app = generate_appearance13(&a).unwrap();
        assert_eq!(app.bbox, [10.0, 10.0, 110.0, 60.0]);
        assert!(app.stream.contains("/GS13M gs"));
        assert!(app.stream.contains("0 50 m"));
        assert!(app.stream.contains("100 50 l"));
        assert!(app.stream.contains("100 0 l"));
        assert!(app.stream.contains("0 0 l"));
        assert!(app.stream.contains("\nf\n"));

        let mut bad = a.clone();
        bad.quadpoints = vec![1.0, 2.0, 3.0];
        assert!(generate_appearance13(&bad).is_err());
        let mut bad2 = a.clone();
        bad2.fill = None;
        assert!(generate_appearance13(&bad2).is_err());
    }

    #[test]
    fn visibility_rules_by_flags_and_context() {
        let mut a = Annotation13::new(AnnotSubtype13::Square, [0.0, 0.0, 10.0, 10.0]);
        assert!(annotation_visible13(&a, false));
        assert!(annotation_visible13(&a, true));

        a.flags.hidden = true;
        assert!(!annotation_visible13(&a, false));
        assert!(!annotation_visible13(&a, true));
        a.flags.hidden = false;

        a.flags.no_view = true;
        assert!(!annotation_visible13(&a, false));
        assert!(annotation_visible13(&a, true));
        a.flags.print = false;
        assert!(!annotation_visible13(&a, true));

        a.flags.no_view = false;
        a.flags.invisible = true;
        assert!(!annotation_visible13(&a, false));

        let mut b = Annotation13::new(AnnotSubtype13::Text, [0.0, 0.0, 20.0, 20.0]);
        b.flags.print = true;
        let annots = vec![a, b];
        assert_eq!(count_visible13(&annots, false), 1);
        assert_eq!(count_visible13(&annots, true), 1);
    }

    #[test]
    fn freetext_escapes_and_wraps_lines() {
        let mut a =
            Annotation13::new(AnnotSubtype13::FreeText, [0.0, 0.0, 200.0, 80.0]);
        a.contents = Some("a(b)\\c\nsecond".to_string());
        a.font_size = 10.0;
        let app = generate_appearance13(&a).unwrap();
        assert!(app.stream.contains("(a\\(b\\)\\\\c) Tj"));
        assert!(app.stream.contains("(second) Tj"));
        assert!(app.stream.contains("0 -12 Td"));
        assert_eq!(app.fonts, vec!["Helv".to_string()]);

        let mut bad = a.clone();
        bad.contents = Some("   ".to_string());
        assert!(generate_appearance13(&bad).is_err());
        bad.contents = None;
        assert!(generate_appearance13(&bad).is_err());
    }

    #[test]
    fn link_and_line_validation_and_streams() {
        let mut link = Annotation13::new(AnnotSubtype13::Link, [5.0, 5.0, 50.0, 20.0]);
        assert!(generate_appearance13(&link).is_err());
        link.dest_page = Some(3);
        link.border_width = 0.0;
        let app = generate_appearance13(&link).unwrap();
        assert!(!app.stream.contains(" re"));
        link.border_width = 1.0;
        let app = generate_appearance13(&link).unwrap();
        assert!(app.stream.contains(" re"));
        assert!(app.stream.contains("\nS\n"));

        let mut line = Annotation13::new(AnnotSubtype13::Line, [0.0, 0.0, 100.0, 100.0]);
        line.line = Some([10.0, 10.0, 10.0, 10.0]);
        assert!(generate_appearance13(&line).is_err());
        line.line = Some([10.0, 10.0, 90.0, 80.0]);
        line.border_width = 2.0;
        let app = generate_appearance13(&line).unwrap();
        assert_eq!(app.bbox, [-1.0, -1.0, 101.0, 101.0]);
        assert!(app.stream.contains("11 11 m"));
        assert!(app.stream.contains("91 81 l"));
    }

    #[test]
    fn annotation_shape_refusals() {
        let mut a = Annotation13::new(AnnotSubtype13::Square, [10.0, 10.0, 10.0, 20.0]);
        assert!(validate_annotation13(&a).is_err());
        a.rect = [0.0, 0.0, 10.0, 10.0];
        a.opacity = 1.5;
        assert!(validate_annotation13(&a).is_err());
        a.opacity = 1.0;
        a.fill = Some([2.0, 0.0, 0.0]);
        assert!(validate_annotation13(&a).is_err());
        a.fill = None;
        a.border_width = -1.0;
        assert!(validate_annotation13(&a).is_err());
    }

    // -- Hinting ------------------------------------------------------

    fn engine13(ppem: i32, cvt: &[i32]) -> HintEngine13 {
        let mut e = HintEngine13::new13(ppem, 2048, cvt, 4).unwrap();
        e.set_glyph_points13(
            &[
                (0, 0, true),
                (200, 0, true),
                (400, 0, true),
                (600, 0, true),
            ],
            &[(0, 3)],
        )
        .unwrap();
        e
    }

    #[test]
    fn mdap_rounds_point_to_grid() {
        // ppem 16 / upem 2048: point 1 sits at 100 F26Dot6.
        let mut e = engine13(16, &[]);
        assert_eq!(e.point13(1, 1).unwrap(), (100, 0));
        // SVTCA x; SRP0 1; MDAP[1] 1.
        let prog = [0x01, 0xB0, 0x01, 0x10, 0xB0, 0x01, 0x2F];
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (128, 0));
    }

    #[test]
    fn miap_uses_cvt_with_cut_in() {
        // CVT 160fu -> 80; |80-100| <= 68 so CVT wins, rounds to 64.
        let mut e = engine13(16, &[160]);
        let prog = [0x01, 0xB0, 0x01, 0xB0, 0x00, 0x3F];
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (64, 0));

        // CVT 400fu -> 200; |200-100| > 68 so the original
        // position stands and rounds to 128.
        let mut e = engine13(16, &[400]);
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (128, 0));
    }

    #[test]
    fn mirp_and_mdrp_measure_stems() {
        // Point 2 at 340fu -> 170. CVT 260fu -> 130.
        let mut e = HintEngine13::new13(16, 2048, &[260], 0).unwrap();
        e.set_glyph_points13(&[(0, 0, true), (340, 0, true)], &[(0, 1)])
            .unwrap();
        // SVTCA x; SRP0 0; MDAP[1] 0; MIRP[00101] p1 cvt0.
        let prog = [
            0x01, 0xB0, 0x00, 0x10, 0xB0, 0x00, 0x2F, 0xB0, 0x01, 0xB0, 0x00,
            0xE5,
        ];
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (128, 0));

        // MDRP[00101] uses the original distance 170 -> 192.
        let mut e = HintEngine13::new13(16, 2048, &[260], 0).unwrap();
        e.set_glyph_points13(&[(0, 0, true), (340, 0, true)], &[(0, 1)])
            .unwrap();
        let prog = [
            0x01, 0xB0, 0x00, 0x10, 0xB0, 0x00, 0x2F, 0xB0, 0x01, 0xC5,
        ];
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (192, 0));
    }

    #[test]
    fn fdef_call_and_if_else() {
        // Function 1: if MPPEM > 12 push 5+3 else push 1.
        let fpgm = [
            0xB0, 0x01, 0x2C, // PUSHB 1; FDEF
            0x4B, 0xB0, 0x0C, 0x52, // MPPEM; PUSHB 12; GT
            0x58, // IF
            0xB0, 0x05, 0xB0, 0x03, 0x60, // 5 3 ADD
            0x1B, // ELSE
            0xB0, 0x01, // 1
            0x59, // EIF
            0x2D, // ENDF
        ];
        // Glyph: SVTCA x; PUSHB 1 (point); CALL 1; SHPIX.
        let glyph = [0x01, 0xB0, 0x01, 0xB0, 0x01, 0x2B, 0x38];

        let mut e = engine13(16, &[]);
        e.run13(&fpgm).unwrap();
        e.run13(&glyph).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (108, 0));

        let mut e = engine13(10, &[]);
        e.run13(&fpgm).unwrap();
        e.run13(&glyph).unwrap();
        // ppem 10: point 1 at 200*10*64/2048 = 62 (integer math:
        // 128000/2048 = 62), shifted by 1.
        assert_eq!(e.point13(1, 1).unwrap(), (63, 0));
    }

    #[test]
    fn iup_interpolates_untouched_points() {
        let mut e = engine13(16, &[]);
        // Touch p0 (0->0) and p2 (100->128), then IUP x.
        let prog = [
            0x01, 0xB0, 0x00, 0x10, 0xB0, 0x00, 0x2F, // p0
            0xB0, 0x02, 0x10, 0xB0, 0x02, 0x2F, // p2
            0x31, // IUP x
        ];
        e.run13(&prog).unwrap();
        // p2 rounds 200 -> 192; p1 interpolates 100 between
        // (0,0) and (200,192) -> 96; p3 shifts with p2 -> 292.
        assert_eq!(e.point13(1, 1).unwrap(), (96, 0));
        assert_eq!(e.point13(1, 3).unwrap(), (292, 0));
    }

    #[test]
    fn deltap_applies_at_matching_ppem_only() {
        // delta_base 9, ppem 16 -> selector 7; magnitude 8 -> +1
        // step of 64>>3 = 8. arg = 0x78 = 120.
        let prog = [0x01, 0xB0, 0x01, 0xB0, 120, 0xB0, 0x01, 0x5D];
        let mut e = engine13(16, &[]);
        e.run13(&prog).unwrap();
        assert_eq!(e.point13(1, 1).unwrap(), (108, 0));

        let mut e = engine13(15, &[]);
        e.run13(&prog).unwrap();
        // ppem 15: point 1 at 200*15*64/2048 = 93, unmoved.
        assert_eq!(e.point13(1, 1).unwrap(), (93, 0));
    }

    #[test]
    fn hinting_refusals() {
        let mut e = engine13(16, &[]);
        assert!(e.run13(&[0x21]).is_err()); // POP underflow
        assert!(e.run13(&[0x28]).is_err()); // unknown opcode
        assert!(e.run13(&[0xB0, 0x01, 0xB0, 0x00, 0x62]).is_err()); // DIV by 0
        assert!(e.run13(&[0xB0, 100, 0x1C]).is_err()); // jump out of range
        assert!(e.run13(&[0xB0, 0x09, 0x2B]).is_err()); // undefined function
        // Perpendicular freedom vector cannot move a point.
        let prog = [0x03, 0x04, 0xB0, 0x01, 0xB0, 64, 0x38];
        assert!(e.run13(&prog).is_err());
        // Bad point index.
        assert!(e.run13(&[0xB0, 99, 0x10, 0xB0, 99, 0x2F]).is_err());
    }

    #[test]
    fn super_rounding_modes() {
        assert_eq!(super_round13(100, 64, 0, 32), 128);
        assert_eq!(super_round13(80, 64, 0, 32), 64);
        assert_eq!(super_round13(96, 64, 0, 32), 128);
        assert_eq!(super_round13(95, 64, 0, 32), 64);
        assert_eq!(super_round13(-100, 64, 0, 32), -128);
        assert_eq!(super_round13(100, 64, 32, 32), 96);
        assert_eq!(round_up_grid13(65), 128);
        assert_eq!(round_up_grid13(64), 64);
        assert_eq!(round_down_grid13(65), 64);
        assert_eq!(round_down_grid13(-1), -64);
    }

    #[test]
    fn interpolate_between_anchors() {
        assert_eq!(interpolate13(50, 0, 100, 0, 128), 64);
        assert_eq!(interpolate13(-10, 0, 100, 10, 128), 0);
        assert_eq!(interpolate13(150, 0, 100, 0, 128), 178);
        assert_eq!(interpolate13(50, 100, 0, 128, 0), 64);
    }

    // -- Adam7 --------------------------------------------------------

    #[test]
    fn adam7_passes_for_8x8() {
        let passes = adam7_passes13(8, 8).unwrap();
        assert_eq!(passes.len(), 7);
        let dims: Vec<(u32, u32)> =
            passes.iter().map(|p| (p.width, p.height)).collect();
        assert_eq!(
            dims,
            vec![(1, 1), (1, 1), (2, 1), (2, 2), (4, 2), (4, 4), (8, 4)]
        );
        let total: u32 = passes.iter().map(|p| p.width * p.height).sum();
        assert_eq!(total, 64);
    }

    #[test]
    fn adam7_locate_pixel_round_trip() {
        assert_eq!(adam7_locate13(8, 8, 1, 0).unwrap(), (6, 0, 0));
        assert_eq!(adam7_locate13(8, 8, 1, 1).unwrap(), (7, 0, 1));
        assert_eq!(adam7_locate13(8, 8, 0, 1).unwrap(), (7, 0, 0));
        assert_eq!(adam7_locate13(8, 8, 4, 4).unwrap(), (3, 0, 1));
        for y in 0..11 {
            for x in 0..13 {
                let (pass, row, col) = adam7_locate13(13, 11, x, y).unwrap();
                assert_eq!(adam7_pixel13(13, 11, pass, row, col).unwrap(), (x, y));
            }
        }
        let order = adam7_stream_order13(13, 11).unwrap();
        assert_eq!(order.len(), 143);
        let mut seen = std::collections::HashSet::new();
        for (_, x, y) in &order {
            assert!(seen.insert((*x, *y)));
        }
        assert!(adam7_locate13(8, 8, 8, 0).is_err());
        assert!(adam7_pixel13(8, 8, 8, 0, 0).is_err());
    }

    #[test]
    fn adam7_raw_sizes_and_packing() {
        assert_eq!(adam7_raw_size13(1, 1, 8, 1).unwrap(), 2);
        assert_eq!(adam7_raw_size13(8, 8, 8, 3).unwrap(), 207);
        assert_eq!(adam7_row_bytes13(10, 1, 1).unwrap(), 3);
        assert_eq!(adam7_row_bytes13(9, 2, 1).unwrap(), 4);
        assert_eq!(adam7_row_bytes13(3, 16, 4).unwrap(), 25);
        assert!(adam7_row_bytes13(10, 3, 1).is_err());
        assert!(adam7_row_bytes13(10, 2, 3).is_err());
        assert!(adam7_passes13(0, 8).is_err());
    }

    // -- Lab gradients --------------------------------------------------

    #[test]
    fn lab_conversion_known_values() {
        let white = srgb_to_lab13(Srgb13 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        });
        assert!((white.l - 100.0).abs() < 0.01);
        assert!(white.a.abs() < 0.05);
        assert!(white.b.abs() < 0.05);
        let black = srgb_to_lab13(Srgb13 {
            r: 0.0,
            g: 0.0,
            b: 0.0,
        });
        assert!(black.l.abs() < 0.01);
        let red = srgb_to_lab13(Srgb13 {
            r: 1.0,
            g: 0.0,
            b: 0.0,
        });
        assert!((red.l - 53.24).abs() < 0.5);
        assert!((red.a - 80.09).abs() < 0.5);
        assert!((red.b - 67.20).abs() < 0.5);
        // Round trip (red sits on the gamut boundary, so the
        // clamp flag may trip on matrix epsilon; components
        // must still land back on red).
        let (back, _) = lab_to_srgb13(red);
        assert!((back.r - 1.0).abs() < 0.01);
        assert!(back.g.abs() < 0.01);
        assert!(back.b.abs() < 0.01);
        let (white_back, white_clamped) = lab_to_srgb13(white);
        assert!(!white_clamped);
        assert!((white_back.r - 1.0).abs() < 0.001);
        // Extreme Lab is out of gamut.
        let (_, clamped) = lab_to_srgb13(Lab13 {
            l: 50.0,
            a: 120.0,
            b: -120.0,
        });
        assert!(clamped);
    }

    #[test]
    fn lab_gradient_midpoint_is_perceptual() {
        let g = GradientLab13::new13(vec![
            (
                0.0,
                Srgb13 {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                },
            ),
            (
                1.0,
                Srgb13 {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                },
            ),
        ])
        .unwrap();
        assert!((g.sample_lab13(0.5).l - 50.0).abs() < 0.01);
        let srgb_mid = g.sample_srgb13(0.5);
        assert_eq!(srgb_mid.r, 0.5);
        let srgb_mid_l = srgb_to_lab13(srgb_mid).l;
        assert!(srgb_mid_l > 53.0);
        let (lab_mid, _) = g.sample13(0.5);
        assert!(lab_mid.r < 0.5);
        assert!((lab_mid.r - lab_mid.g).abs() < 0.001);
        // Endpoints are exact.
        let (start, _) = g.sample13(0.0);
        assert!(start.r.abs() < 0.001);
        let (end, _) = g.sample13(1.0);
        assert!((end.r - 1.0).abs() < 0.001);
    }

    #[test]
    fn lab_gradient_steps_are_even() {
        let g = GradientLab13::new13(vec![
            (
                0.0,
                Srgb13 {
                    r: 1.0,
                    g: 0.0,
                    b: 0.0,
                },
            ),
            (
                1.0,
                Srgb13 {
                    r: 0.0,
                    g: 0.0,
                    b: 1.0,
                },
            ),
        ])
        .unwrap();
        let lab_max = g.max_step13(11);
        // Measure the sRGB-interpolated path in Lab space.
        let mut srgb_max = 0.0f64;
        let mut prev = srgb_to_lab13(g.sample_srgb13(0.0));
        for i in 1..11 {
            let cur = srgb_to_lab13(g.sample_srgb13(i as f64 / 10.0));
            srgb_max = srgb_max.max(lab_delta_e13(prev, cur));
            prev = cur;
        }
        assert!(lab_max < srgb_max, "lab {lab_max} srgb {srgb_max}");
    }

    #[test]
    fn gradient_hard_edges_and_validation() {
        let black = Srgb13 {
            r: 0.0,
            g: 0.0,
            b: 0.0,
        };
        let red = Srgb13 {
            r: 1.0,
            g: 0.0,
            b: 0.0,
        };
        let blue = Srgb13 {
            r: 0.0,
            g: 0.0,
            b: 1.0,
        };
        let white = Srgb13 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        };
        let g = GradientLab13::new13(vec![
            (0.0, black),
            (0.5, red),
            (0.5, blue),
            (1.0, white),
        ])
        .unwrap();
        let (at_edge, _) = g.sample13(0.5);
        assert!((at_edge.b - 1.0).abs() < 0.01);
        assert!(at_edge.r.abs() < 0.01);
        let (before, _) = g.sample13(0.499);
        assert!(before.r > 0.9);

        assert!(GradientLab13::new13(vec![(0.0, black)]).is_err());
        assert!(
            GradientLab13::new13(vec![(0.5, black), (0.25, white)]).is_err()
        );
        assert!(
            GradientLab13::new13(vec![(0.0, black), (1.5, white)]).is_err()
        );
    }
}
