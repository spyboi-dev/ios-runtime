//! Round 15: PDF optional-content state, color conversion chains,
//! ligature-aware text shaping, and stencil-mask clipping.

use std::collections::{HashMap, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round15Error {
    OptionalContent(String),
    ColorChain(String),
    Text(String),
    Stencil(String),
}

impl fmt::Display for Round15Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round15Error::OptionalContent(m) => write!(f, "optional content: {m}"),
            Round15Error::ColorChain(m) => write!(f, "color chain: {m}"),
            Round15Error::Text(m) => write!(f, "text: {m}"),
            Round15Error::Stencil(m) => write!(f, "stencil: {m}"),
        }
    }
}

impl std::error::Error for Round15Error {}

pub type Round15Result<T> = Result<T, Round15Error>;

fn err_oc(msg: &str) -> Round15Error {
    Round15Error::OptionalContent(msg.to_string())
}
fn err_color(msg: &str) -> Round15Error {
    Round15Error::ColorChain(msg.to_string())
}
fn err_text(msg: &str) -> Round15Error {
    Round15Error::Text(msg.to_string())
}
fn err_stencil(msg: &str) -> Round15Error {
    Round15Error::Stencil(msg.to_string())
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// PDF optional content (OCG state, usage, and membership policies)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcUse15 {
    View,
    Print,
    Export,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcIntent15 {
    View,
    Design,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcGroup15 {
    pub id: String,
    pub name: String,
    pub default_on: bool,
    pub locked: bool,
    pub intents: Vec<OcIntent15>,
    /// Inclusive minimum, exclusive maximum zoom range.
    pub zoom_range: Option<(f64, f64)>,
    pub view: bool,
    pub print: bool,
    pub export: bool,
}

impl OcGroup15 {
    pub fn new(id: &str, default_on: bool) -> Self {
        OcGroup15 {
            id: id.to_string(),
            name: id.to_string(),
            default_on,
            locked: false,
            intents: vec![OcIntent15::View],
            zoom_range: None,
            view: true,
            print: true,
            export: true,
        }
    }

    pub fn locked(mut self) -> Self {
        self.locked = true;
        self
    }

    pub fn zoom(mut self, min: f64, max: f64) -> Self {
        self.zoom_range = Some((min, max));
        self
    }

    pub fn uses(mut self, view: bool, print: bool, export: bool) -> Self {
        self.view = view;
        self.print = print;
        self.export = export;
        self
    }

    fn allows_use(&self, usage: OcUse15) -> bool {
        match usage {
            OcUse15::View => self.view && self.intents.contains(&OcIntent15::View),
            OcUse15::Print => self.print,
            OcUse15::Export => self.export,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcPolicy15 {
    AnyOn,
    AllOn,
    AnyOff,
    AllOff,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcMembership15 {
    pub groups: Vec<String>,
    pub policy: OcPolicy15,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcState15 {
    groups: Vec<OcGroup15>,
    states: HashMap<String, bool>,
}

impl OcState15 {
    pub fn new(groups: Vec<OcGroup15>) -> Round15Result<Self> {
        let mut seen = HashSet::new();
        let mut states = HashMap::new();
        for group in &groups {
            if group.id.trim().is_empty() {
                return Err(err_oc("optional content group with empty id"));
            }
            if !seen.insert(group.id.clone()) {
                return Err(err_oc(&format!("duplicate optional content group {}", group.id)));
            }
            if group.intents.is_empty() {
                return Err(err_oc(&format!("group {} has no intent", group.id)));
            }
            if let Some((min, max)) = group.zoom_range {
                if !finite(min) || !finite(max) || min < 0.0 || max <= min {
                    return Err(err_oc(&format!("group {} has invalid zoom range", group.id)));
                }
            }
            states.insert(group.id.clone(), group.default_on);
        }
        Ok(OcState15 { groups, states })
    }

    fn group(&self, id: &str) -> Round15Result<&OcGroup15> {
        self.groups
            .iter()
            .find(|g| g.id == id)
            .ok_or_else(|| err_oc(&format!("unknown optional content group {id}")))
    }

    pub fn state15(&self, id: &str) -> Round15Result<bool> {
        self.group(id)?;
        Ok(self.states[id])
    }

    /// Change one group's state. Returns whether the state changed.
    /// Locked groups refuse a change but accept a redundant set.
    pub fn set_visible15(&mut self, id: &str, on: bool) -> Round15Result<bool> {
        let group = self.group(id)?.clone();
        let old = self.states[id];
        if old == on {
            return Ok(false);
        }
        if group.locked {
            return Err(err_oc(&format!("optional content group {id} is locked")));
        }
        self.states.insert(id.to_string(), on);
        Ok(true)
    }

    pub fn visible15(&self, id: &str, usage: OcUse15, zoom: f64) -> Round15Result<bool> {
        if !finite(zoom) || zoom < 0.0 {
            return Err(err_oc("zoom must be finite and non-negative"));
        }
        let group = self.group(id)?;
        if !self.states[id] || !group.allows_use(usage) {
            return Ok(false);
        }
        if let Some((min, max)) = group.zoom_range {
            if zoom < min || zoom >= max {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub fn membership_visible15(
        &self,
        membership: &OcMembership15,
        usage: OcUse15,
        zoom: f64,
    ) -> Round15Result<bool> {
        if membership.groups.is_empty() {
            return Err(err_oc("membership policy has no groups"));
        }
        let mut states = Vec::with_capacity(membership.groups.len());
        for id in &membership.groups {
            states.push(self.visible15(id, usage, zoom)?);
        }
        Ok(match membership.policy {
            OcPolicy15::AnyOn => states.iter().any(|v| *v),
            OcPolicy15::AllOn => states.iter().all(|v| *v),
            OcPolicy15::AnyOff => states.iter().any(|v| !*v),
            OcPolicy15::AllOff => states.iter().all(|v| !*v),
        })
    }

    pub fn visible_groups15(&self, usage: OcUse15, zoom: f64) -> Round15Result<Vec<String>> {
        let mut out = Vec::new();
        for group in &self.groups {
            if self.visible15(&group.id, usage, zoom)? {
                out.push(group.id.clone());
            }
        }
        Ok(out)
    }

    pub fn visible_count15(&self, usage: OcUse15, zoom: f64) -> Round15Result<usize> {
        Ok(self.visible_groups15(usage, zoom)?.len())
    }

    /// Apply a preset to every unlocked group. The return value is
    /// the number of groups whose state changed.
    pub fn apply_preset15(&mut self, on: bool) -> usize {
        let mut changed = 0;
        for group in &self.groups {
            if !group.locked && self.states[&group.id] != on {
                self.states.insert(group.id.clone(), on);
                changed += 1;
            }
        }
        changed
    }

    pub fn reset_defaults15(&mut self) -> usize {
        let mut changed = 0;
        for group in &self.groups {
            if !group.locked && self.states[&group.id] != group.default_on {
                self.states.insert(group.id.clone(), group.default_on);
                changed += 1;
            }
        }
        changed
    }
}

// ---------------------------------------------------------------------
// Color conversion chains

#[derive(Debug, Clone, PartialEq)]
pub enum ColorStep15 {
    Matrix([[f64; 3]; 3]),
    /// Encode with exponent 1/gamma.
    Gamma(f64),
    /// Decode with exponent gamma.
    InverseGamma(f64),
    XyzToLab,
    LabToXyz,
    RgbToCmyk,
    CmykToRgb,
    Scale(Vec<f64>),
    Offset(Vec<f64>),
}

impl ColorStep15 {
    fn output_components(&self, input: usize) -> Round15Result<usize> {
        match self {
            ColorStep15::Matrix(m) => {
                if input != 3 {
                    return Err(err_color("matrix step needs 3 components"));
                }
                if m.iter().flatten().any(|v| !finite(*v)) {
                    return Err(err_color("matrix step has a non-finite value"));
                }
                Ok(3)
            }
            ColorStep15::Gamma(g) | ColorStep15::InverseGamma(g) => {
                if !finite(*g) || *g <= 0.0 {
                    return Err(err_color("gamma must be positive and finite"));
                }
                Ok(input)
            }
            ColorStep15::XyzToLab | ColorStep15::LabToXyz => {
                if input != 3 {
                    return Err(err_color("XYZ/Lab step needs 3 components"));
                }
                Ok(3)
            }
            ColorStep15::RgbToCmyk => {
                if input != 3 {
                    return Err(err_color("RGB to CMYK step needs 3 components"));
                }
                Ok(4)
            }
            ColorStep15::CmykToRgb => {
                if input != 4 {
                    return Err(err_color("CMYK to RGB step needs 4 components"));
                }
                Ok(3)
            }
            ColorStep15::Scale(values) | ColorStep15::Offset(values) => {
                if values.len() != input {
                    return Err(err_color("scale/offset component count mismatch"));
                }
                if values.iter().any(|v| !finite(*v)) {
                    return Err(err_color("scale/offset has a non-finite value"));
                }
                Ok(input)
            }
        }
    }

    fn apply(&self, input: &[f64]) -> Vec<f64> {
        match self {
            ColorStep15::Matrix(m) => (0..3)
                .map(|row| m[row][0] * input[0] + m[row][1] * input[1] + m[row][2] * input[2])
                .collect(),
            ColorStep15::Gamma(g) => input
                .iter()
                .map(|v| v.signum() * v.abs().powf(1.0 / g))
                .collect(),
            ColorStep15::InverseGamma(g) => input
                .iter()
                .map(|v| v.signum() * v.abs().powf(*g))
                .collect(),
            ColorStep15::XyzToLab => xyz_to_lab15([input[0], input[1], input[2]]).to_vec(),
            ColorStep15::LabToXyz => lab_to_xyz15([input[0], input[1], input[2]]).to_vec(),
            ColorStep15::RgbToCmyk => {
                let r = input[0].clamp(0.0, 1.0);
                let g = input[1].clamp(0.0, 1.0);
                let b = input[2].clamp(0.0, 1.0);
                let k = 1.0 - r.max(g).max(b);
                if k >= 1.0 {
                    vec![0.0, 0.0, 0.0, 1.0]
                } else {
                    vec![(1.0 - r - k) / (1.0 - k), (1.0 - g - k) / (1.0 - k), (1.0 - b - k) / (1.0 - k), k]
                }
            }
            ColorStep15::CmykToRgb => {
                let c = input[0].clamp(0.0, 1.0);
                let m = input[1].clamp(0.0, 1.0);
                let y = input[2].clamp(0.0, 1.0);
                let k = input[3].clamp(0.0, 1.0);
                vec![(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]
            }
            ColorStep15::Scale(values) => input.iter().zip(values).map(|(a, b)| a * b).collect(),
            ColorStep15::Offset(values) => input.iter().zip(values).map(|(a, b)| a + b).collect(),
        }
    }
}

fn lab_f(t: f64) -> f64 {
    const D: f64 = 6.0 / 29.0;
    if t > D * D * D {
        t.cbrt()
    } else {
        t / (3.0 * D * D) + 4.0 / 29.0
    }
}

fn lab_f_inv(t: f64) -> f64 {
    const D: f64 = 6.0 / 29.0;
    if t > D {
        t * t * t
    } else {
        3.0 * D * D * (t - 4.0 / 29.0)
    }
}

pub fn xyz_to_lab15(xyz: [f64; 3]) -> [f64; 3] {
    let fx = lab_f(xyz[0] / 0.95047);
    let fy = lab_f(xyz[1]);
    let fz = lab_f(xyz[2] / 1.08883);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

pub fn lab_to_xyz15(lab: [f64; 3]) -> [f64; 3] {
    let fy = (lab[0] + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    [0.95047 * lab_f_inv(fx), lab_f_inv(fy), 1.08883 * lab_f_inv(fz)]
}

#[derive(Debug, Clone, PartialEq)]
pub struct ColorChain15 {
    input_components: usize,
    output_components: usize,
    steps: Vec<ColorStep15>,
}

impl ColorChain15 {
    pub fn new(input_components: usize, steps: Vec<ColorStep15>) -> Round15Result<Self> {
        if input_components == 0 {
            return Err(err_color("color chain input must have components"));
        }
        let mut components = input_components;
        for step in &steps {
            components = step.output_components(components)?;
        }
        Ok(ColorChain15 {
            input_components,
            output_components: components,
            steps,
        })
    }

    pub fn srgb_to_lab15() -> Self {
        ColorChain15::new(
            3,
            vec![
                ColorStep15::InverseGamma(2.2),
                ColorStep15::Matrix([
                    [0.4124, 0.3576, 0.1805],
                    [0.2126, 0.7152, 0.0722],
                    [0.0193, 0.1192, 0.9505],
                ]),
                ColorStep15::XyzToLab,
            ],
        )
        .expect("built-in sRGB chain is valid")
    }

    pub fn input_components(&self) -> usize {
        self.input_components
    }

    pub fn output_components(&self) -> usize {
        self.output_components
    }

    pub fn apply15(&self, color: &[f64]) -> Round15Result<Vec<f64>> {
        if color.len() != self.input_components {
            return Err(err_color("color component count mismatch"));
        }
        if color.iter().any(|v| !finite(*v)) {
            return Err(err_color("color has a non-finite component"));
        }
        let mut current = color.to_vec();
        for step in &self.steps {
            current = step.apply(&current);
        }
        Ok(current)
    }

    pub fn apply_clamped15(&self, color: &[f64]) -> Round15Result<Vec<f64>> {
        Ok(self
            .apply15(color)?
            .into_iter()
            .map(|v| v.clamp(0.0, 1.0))
            .collect())
    }

    /// Compose a chain made only of matrix steps into one matrix.
    pub fn composed_matrix15(&self) -> Option<[[f64; 3]; 3]> {
        let mut result = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        for step in &self.steps {
            let ColorStep15::Matrix(m) = step else {
                return None;
            };
            let mut next = [[0.0; 3]; 3];
            for row in 0..3 {
                for col in 0..3 {
                    next[row][col] = (0..3).map(|k| m[row][k] * result[k][col]).sum();
                }
            }
            result = next;
        }
        Some(result)
    }
}

// ---------------------------------------------------------------------
// Ligature-aware text shaping and line layout

#[derive(Debug, Clone, PartialEq)]
pub struct Glyph15 {
    pub id: u32,
    pub cluster: String,
    pub advance: f64,
    pub kern_before: f64,
    pub ligature: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextLine15 {
    pub text: String,
    pub glyphs: Vec<Glyph15>,
    pub width: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextShaper15 {
    advances: HashMap<char, f64>,
    default_advance: f64,
    ligatures: Vec<(Vec<char>, u32, f64)>,
    kerning: HashMap<(u32, u32), f64>,
}

impl TextShaper15 {
    pub fn new(
        advances: HashMap<char, f64>,
        default_advance: f64,
        ligatures: Vec<(&str, u32, f64)>,
        kerning: HashMap<(u32, u32), f64>,
    ) -> Round15Result<Self> {
        if !finite(default_advance) || default_advance < 0.0 {
            return Err(err_text("default advance must be finite and non-negative"));
        }
        if advances.values().any(|v| !finite(*v) || *v < 0.0) {
            return Err(err_text("glyph advances must be finite and non-negative"));
        }
        if kerning.values().any(|v| !finite(*v)) {
            return Err(err_text("kerning values must be finite"));
        }
        let mut parsed = Vec::new();
        for (text, id, advance) in ligatures {
            let chars: Vec<char> = text.chars().collect();
            if chars.len() < 2 {
                return Err(err_text("ligature must contain at least two characters"));
            }
            if !finite(advance) || advance < 0.0 {
                return Err(err_text("ligature advance must be finite and non-negative"));
            }
            parsed.push((chars, id, advance));
        }
        parsed.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.0.cmp(&b.0)));
        Ok(TextShaper15 {
            advances,
            default_advance,
            ligatures: parsed,
            kerning,
        })
    }

    pub fn shape15(&self, text: &str) -> Vec<Glyph15> {
        let chars: Vec<char> = text.chars().collect();
        let mut glyphs = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let mut matched = None;
            for (ligature, id, advance) in &self.ligatures {
                if chars[i..].starts_with(ligature) {
                    matched = Some((ligature.clone(), *id, *advance));
                    break;
                }
            }
            let glyph = if let Some((ligature, id, advance)) = matched {
                let cluster: String = ligature.iter().collect();
                i += ligature.len();
                Glyph15 {
                    id,
                    cluster,
                    advance,
                    kern_before: 0.0,
                    ligature: true,
                }
            } else {
                let c = chars[i];
                i += 1;
                Glyph15 {
                    id: c as u32,
                    cluster: c.to_string(),
                    advance: *self.advances.get(&c).unwrap_or(&self.default_advance),
                    kern_before: 0.0,
                    ligature: false,
                }
            };
            glyphs.push(glyph);
        }
        for i in 1..glyphs.len() {
            let pair = (glyphs[i - 1].id, glyphs[i].id);
            glyphs[i].kern_before = *self.kerning.get(&pair).unwrap_or(&0.0);
        }
        glyphs
    }

    pub fn width15(&self, glyphs: &[Glyph15]) -> f64 {
        glyphs.iter().map(|g| g.advance + g.kern_before).sum()
    }

    fn line_from_glyphs(&self, glyphs: Vec<Glyph15>) -> TextLine15 {
        let width = self.width15(&glyphs);
        let text = glyphs.iter().map(|g| g.cluster.as_str()).collect();
        TextLine15 { text, glyphs, width }
    }

    fn split_word(&self, word: &[Glyph15], max_width: f64) -> Round15Result<Vec<Vec<Glyph15>>> {
        let mut chunks = Vec::new();
        let mut current = Vec::new();
        for glyph in word {
            let mut candidate = current.clone();
            candidate.push(glyph.clone());
            if self.width15(&candidate) <= max_width + 1e-9 {
                current = candidate;
                continue;
            }
            if current.is_empty() {
                return Err(err_text("one glyph is wider than the line"));
            }
            chunks.push(current);
            current = vec![glyph.clone()];
            if self.width15(&current) > max_width + 1e-9 {
                return Err(err_text("one glyph is wider than the line"));
            }
        }
        if !current.is_empty() {
            chunks.push(current);
        }
        Ok(chunks)
    }

    /// Greedy line breaking. Words stay whole when they fit; a word
    /// wider than the line breaks only between shaped glyphs, so a
    /// ligature cluster is never split.
    pub fn layout_lines15(&self, text: &str, max_width: f64) -> Round15Result<Vec<TextLine15>> {
        if !finite(max_width) || max_width <= 0.0 {
            return Err(err_text("line width must be positive and finite"));
        }
        let mut tokens: Vec<(bool, Vec<Glyph15>)> = Vec::new();
        let mut current = String::new();
        let mut current_space: Option<bool> = None;
        for c in text.chars() {
            let is_space = c.is_whitespace();
            if current_space == Some(is_space) || current_space.is_none() {
                current.push(c);
                current_space = Some(is_space);
            } else {
                tokens.push((current_space.unwrap(), self.shape15(&current)));
                current = c.to_string();
                current_space = Some(is_space);
            }
        }
        if !current.is_empty() {
            tokens.push((current_space.unwrap_or(false), self.shape15(&current)));
        }

        let mut lines = Vec::new();
        let mut line: Vec<Glyph15> = Vec::new();
        let mut pending_space: Vec<Glyph15> = Vec::new();
        for (is_space, glyphs) in tokens {
            if is_space {
                if !line.is_empty() {
                    pending_space = glyphs;
                }
                continue;
            }
            let chunks = if self.width15(&glyphs) > max_width {
                self.split_word(&glyphs, max_width)?
            } else {
                vec![glyphs]
            };
            for (chunk_index, chunk) in chunks.into_iter().enumerate() {
                let space = if chunk_index == 0 {
                    pending_space.clone()
                } else {
                    Vec::new()
                };
                let mut candidate = line.clone();
                candidate.extend(space.iter().cloned());
                candidate.extend(chunk.iter().cloned());
                if !line.is_empty() && self.width15(&candidate) > max_width + 1e-9 {
                    lines.push(self.line_from_glyphs(line));
                    line = chunk;
                } else {
                    line = candidate;
                }
                pending_space.clear();
            }
        }
        if !line.is_empty() || lines.is_empty() {
            lines.push(self.line_from_glyphs(line));
        }
        Ok(lines)
    }

    pub fn justification_gap15(&self, line: &TextLine15, target_width: f64) -> Round15Result<f64> {
        if !finite(target_width) || target_width < line.width {
            return Err(err_text("justification target is narrower than the line"));
        }
        let gaps = line
            .glyphs
            .iter()
            .filter(|g| g.cluster.chars().all(|c| c.is_whitespace()))
            .count();
        if gaps == 0 {
            return Ok(0.0);
        }
        Ok((target_width - line.width) / gaps as f64)
    }
}

// ---------------------------------------------------------------------
// Stencil masks and image clipping

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StencilOp15 {
    Intersect,
    Union,
    Difference,
    Xor,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stencil15 {
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StencilStats15 {
    pub covered: usize,
    pub total: usize,
    pub coverage: f64,
    pub mean_alpha: f64,
}

impl Stencil15 {
    pub fn new(width: u32, height: u32, alpha: Vec<u8>) -> Round15Result<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| err_stencil("stencil dimensions overflow"))?;
        if width == 0 || height == 0 || alpha.len() != expected {
            return Err(err_stencil("stencil alpha length does not match dimensions"));
        }
        Ok(Stencil15 { width, height, alpha })
    }

    pub fn rect(width: u32, height: u32, rect: (u32, u32, u32, u32), value: u8) -> Round15Result<Self> {
        let mut alpha = vec![0u8; width as usize * height as usize];
        let (x, y, w, h) = rect;
        if x + w > width || y + h > height {
            return Err(err_stencil("stencil rectangle exceeds the mask"));
        }
        for row in y..y + h {
            for col in x..x + w {
                alpha[row as usize * width as usize + col as usize] = value;
            }
        }
        Stencil15::new(width, height, alpha)
    }

    pub fn alpha_at15(&self, x: u32, y: u32) -> Option<u8> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.alpha[y as usize * self.width as usize + x as usize])
    }

    pub fn combine15(&self, other: &Stencil15, op: StencilOp15) -> Round15Result<Stencil15> {
        if self.width != other.width || self.height != other.height {
            return Err(err_stencil("stencil dimensions differ"));
        }
        let alpha = self
            .alpha
            .iter()
            .zip(&other.alpha)
            .map(|(a, b)| match op {
                StencilOp15::Intersect => (*a).min(*b),
                StencilOp15::Union => (*a).max(*b),
                StencilOp15::Difference => a.saturating_sub(*b),
                StencilOp15::Xor => a.abs_diff(*b),
            })
            .collect();
        Stencil15::new(self.width, self.height, alpha)
    }

    pub fn stats15(&self, threshold: u8) -> StencilStats15 {
        let covered = self.alpha.iter().filter(|a| **a >= threshold).count();
        let total = self.alpha.len();
        let mean_alpha = self.alpha.iter().map(|a| *a as f64).sum::<f64>() / total as f64;
        StencilStats15 {
            covered,
            total,
            coverage: covered as f64 / total as f64,
            mean_alpha,
        }
    }

    pub fn resample15(&self, width: u32, height: u32) -> Round15Result<Stencil15> {
        if width == 0 || height == 0 {
            return Err(err_stencil("resampled stencil has a zero dimension"));
        }
        let mut alpha = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height {
            let sy = ((y as u64 * self.height as u64) / height as u64) as u32;
            for x in 0..width {
                let sx = ((x as u64 * self.width as u64) / width as u64) as u32;
                alpha.push(self.alpha_at15(sx.min(self.width - 1), sy.min(self.height - 1)).unwrap());
            }
        }
        Stencil15::new(width, height, alpha)
    }

    /// Multiply image alpha by the stencil. Pixels below the
    /// threshold become fully transparent; `invert` reverses the
    /// mask before it is applied.
    pub fn clip_rgba15(&self, image: &[u8], threshold: u8, invert: bool) -> Round15Result<Vec<u8>> {
        let expected = self.alpha.len() * 4;
        if image.len() != expected {
            return Err(err_stencil("image length does not match stencil dimensions"));
        }
        let mut out = image.to_vec();
        for (i, mask) in self.alpha.iter().enumerate() {
            let mask = if invert { 255 - mask } else { *mask };
            let alpha_index = i * 4 + 3;
            out[alpha_index] = if mask < threshold {
                0
            } else {
                ((out[alpha_index] as u32 * mask as u32) / 255) as u8
            };
        }
        Ok(out)
    }

    pub fn paint15(&self, color: [u8; 4], threshold: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.alpha.len() * 4);
        for mask in &self.alpha {
            out.extend_from_slice(&color[0..3]);
            out.push(if *mask < threshold {
                0
            } else {
                ((color[3] as u32 * *mask as u32) / 255) as u8
            });
        }
        out
    }
}

// ---------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    fn oc_state() -> OcState15 {
        OcState15::new(vec![
            OcGroup15::new("base", true),
            OcGroup15::new("print", true).uses(false, true, false),
            OcGroup15::new("locked", false).locked(),
            OcGroup15::new("zoom", true).zoom(1.0, 2.0),
        ])
        .unwrap()
    }

    #[test]
    fn oc_visibility_uses_state_use_and_zoom() {
        let state = oc_state();
        assert!(state.visible15("base", OcUse15::View, 1.0).unwrap());
        assert!(!state.visible15("print", OcUse15::View, 1.0).unwrap());
        assert!(state.visible15("print", OcUse15::Print, 1.0).unwrap());
        assert!(state.visible15("zoom", OcUse15::View, 1.5).unwrap());
        assert!(!state.visible15("zoom", OcUse15::View, 2.0).unwrap());
        assert_eq!(state.visible_groups15(OcUse15::Print, 1.0).unwrap().len(), 3);
    }

    #[test]
    fn oc_locked_groups_refuse_changes_and_presets_skip_them() {
        let mut state = oc_state();
        assert!(state.set_visible15("locked", true).is_err());
        assert!(!state.set_visible15("locked", false).unwrap());
        assert_eq!(state.apply_preset15(false), 3);
        assert!(!state.state15("base").unwrap());
        assert_eq!(state.reset_defaults15(), 3);
        assert!(state.state15("base").unwrap());
    }

    #[test]
    fn oc_membership_policies_evaluate_group_states() {
        let state = oc_state();
        let any = OcMembership15 {
            groups: vec!["locked".into(), "base".into()],
            policy: OcPolicy15::AnyOn,
        };
        let all = OcMembership15 {
            groups: vec!["locked".into(), "base".into()],
            policy: OcPolicy15::AllOn,
        };
        let any_off = OcMembership15 {
            groups: vec!["locked".into(), "base".into()],
            policy: OcPolicy15::AnyOff,
        };
        assert!(state.membership_visible15(&any, OcUse15::View, 1.0).unwrap());
        assert!(!state.membership_visible15(&all, OcUse15::View, 1.0).unwrap());
        assert!(state.membership_visible15(&any_off, OcUse15::View, 1.0).unwrap());
        assert!(OcState15::new(vec![OcGroup15::new("x", true), OcGroup15::new("x", false)]).is_err());
    }

    #[test]
    fn color_chain_converts_srgb_white_to_lab() {
        let chain = ColorChain15::srgb_to_lab15();
        let lab = chain.apply15(&[1.0, 1.0, 1.0]).unwrap();
        assert!((lab[0] - 100.0).abs() < 0.1);
        assert!(lab[1].abs() < 0.2);
        assert!(lab[2].abs() < 0.2);
        assert_eq!(chain.output_components(), 3);
    }

    #[test]
    fn color_chain_cmyk_round_trips_and_composes_matrices() {
        let chain = ColorChain15::new(
            3,
            vec![ColorStep15::RgbToCmyk, ColorStep15::CmykToRgb],
        )
        .unwrap();
        let out = chain.apply15(&[0.25, 0.5, 0.75]).unwrap();
        assert!((out[0] - 0.25).abs() < 1e-9);
        assert!((out[1] - 0.5).abs() < 1e-9);
        assert!((out[2] - 0.75).abs() < 1e-9);

        let matrices = ColorChain15::new(
            3,
            vec![
                ColorStep15::Matrix([[2.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 4.0]]),
                ColorStep15::Matrix([[0.5, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            ],
        )
        .unwrap();
        assert_eq!(matrices.composed_matrix15().unwrap()[0][0], 1.0);
        assert!(ColorChain15::new(3, vec![ColorStep15::CmykToRgb]).is_err());
    }

    fn shaper() -> TextShaper15 {
        let mut advances = HashMap::new();
        for (c, w) in [('f', 3.0), ('i', 2.0), ('l', 2.0), ('a', 5.0), ('v', 5.0), (' ', 3.0)] {
            advances.insert(c, w);
        }
        let mut kerning = HashMap::new();
        kerning.insert(('a' as u32, 'v' as u32), -1.0);
        TextShaper15::new(
            advances,
            4.0,
            vec![("fi", 900, 4.0), ("ffi", 901, 6.0), ("fl", 902, 4.0)],
            kerning,
        )
        .unwrap()
    }

    #[test]
    fn shaper_prefers_longest_ligature_and_applies_kerning() {
        let shaper = shaper();
        let glyphs = shaper.shape15("ffiav");
        assert_eq!(glyphs.len(), 3);
        assert_eq!(glyphs[0].id, 901);
        assert!(glyphs[0].ligature);
        assert_eq!(glyphs[2].kern_before, -1.0);
        assert_eq!(shaper.width15(&glyphs), 15.0);
    }

    #[test]
    fn layout_wraps_words_without_splitting_ligatures() {
        let shaper = shaper();
        let lines = shaper.layout_lines15("ffi fl ffi", 13.0).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "ffi fl");
        assert_eq!(lines[1].text, "ffi");
        assert!(lines.iter().all(|l| l.width <= 13.0));
        assert!(shaper.layout_lines15("ffi", 5.0).is_err());
    }

    #[test]
    fn justification_gap_uses_inter_word_spaces() {
        let shaper = shaper();
        let lines = shaper.layout_lines15("a v a", 100.0).unwrap();
        assert_eq!(lines.len(), 1);
        let gap = shaper.justification_gap15(&lines[0], lines[0].width + 4.0).unwrap();
        assert_eq!(gap, 2.0);
    }

    #[test]
    fn stencil_combine_and_stats() {
        let a = Stencil15::rect(4, 2, (0, 0, 2, 2), 255).unwrap();
        let b = Stencil15::rect(4, 2, (1, 0, 2, 2), 255).unwrap();
        let inter = a.combine15(&b, StencilOp15::Intersect).unwrap();
        let union = a.combine15(&b, StencilOp15::Union).unwrap();
        let diff = a.combine15(&b, StencilOp15::Difference).unwrap();
        assert_eq!(inter.stats15(1).covered, 2);
        assert_eq!(union.stats15(1).covered, 6);
        assert_eq!(diff.stats15(1).covered, 2);
        assert_eq!(union.stats15(1).coverage, 0.75);
    }

    #[test]
    fn stencil_clip_threshold_invert_and_resample() {
        let stencil = Stencil15::new(2, 1, vec![128, 255]).unwrap();
        let image = vec![10, 20, 30, 200, 40, 50, 60, 100];
        let clipped = stencil.clip_rgba15(&image, 129, false).unwrap();
        assert_eq!(clipped[3], 0);
        assert_eq!(clipped[7], 100);
        let inverted = stencil.clip_rgba15(&image, 1, true).unwrap();
        assert_eq!(inverted[3], 99);
        assert_eq!(inverted[7], 0);
        let small = stencil.resample15(4, 1).unwrap();
        assert_eq!(small.alpha, vec![128, 128, 255, 255]);
        assert!(stencil.clip_rgba15(&image[..4], 1, false).is_err());
    }

    #[test]
    fn stencil_paint_scales_alpha() {
        let stencil = Stencil15::new(2, 1, vec![0, 128]).unwrap();
        let painted = stencil.paint15([9, 8, 7, 200], 1);
        assert_eq!(painted, vec![9, 8, 7, 0, 9, 8, 7, 100]);
        let stats = stencil.stats15(1);
        assert_eq!(stats.covered, 1);
        assert_eq!(stats.mean_alpha, 64.0);
    }

    #[test]
    fn color_chain_scale_offset_and_clamp() {
        let chain = ColorChain15::new(
            3,
            vec![
                ColorStep15::Scale(vec![2.0, 0.5, 1.0]),
                ColorStep15::Offset(vec![0.1, 0.0, -0.2]),
            ],
        )
        .unwrap();
        assert_eq!(chain.apply15(&[0.25, 0.5, 0.1]).unwrap(), vec![0.6, 0.25, -0.1]);
        assert_eq!(chain.apply_clamped15(&[0.25, 0.5, 0.1]).unwrap()[2], 0.0);
        assert!(chain.apply15(&[0.0, 0.0]).is_err());
    }
}
