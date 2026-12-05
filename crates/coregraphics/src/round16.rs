//! Round 16: PDF transparency groups, font subset planning,
//! dashed path stroking, and quality-scaled image interpolation.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Round16Error {
    Transparency(String),
    Font(String),
    Stroke(String),
    Image(String),
}

impl fmt::Display for Round16Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Round16Error::Transparency(m) => write!(f, "transparency group: {m}"),
            Round16Error::Font(m) => write!(f, "font subset: {m}"),
            Round16Error::Stroke(m) => write!(f, "dashed stroke: {m}"),
            Round16Error::Image(m) => write!(f, "image interpolation: {m}"),
        }
    }
}

impl std::error::Error for Round16Error {}

pub type Round16Result<T> = Result<T, Round16Error>;

fn err_t(msg: &str) -> Round16Error {
    Round16Error::Transparency(msg.to_string())
}
fn err_font(msg: &str) -> Round16Error {
    Round16Error::Font(msg.to_string())
}
fn err_stroke(msg: &str) -> Round16Error {
    Round16Error::Stroke(msg.to_string())
}
fn err_image(msg: &str) -> Round16Error {
    Round16Error::Image(msg.to_string())
}

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn finite(v: f64) -> bool {
    v.is_finite()
}

// ---------------------------------------------------------------------
// PDF transparency groups

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pixel16 {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Pixel16 {
    pub const TRANSPARENT: Pixel16 = Pixel16 {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };

    pub fn new(r: f64, g: f64, b: f64, a: f64) -> Round16Result<Self> {
        if ![r, g, b, a].iter().all(|v| finite(*v) && (0.0..=1.0).contains(v)) {
            return Err(err_t("pixel channels must be finite values in 0..=1"));
        }
        Ok(Pixel16 { r, g, b, a })
    }

    pub fn luminance16(self) -> f64 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    fn scaled_alpha(self, scale: f64) -> Self {
        Pixel16 {
            a: clamp01(self.a * scale),
            ..self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blend16 {
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
}

fn blend_channel(mode: Blend16, backdrop: f64, source: f64) -> f64 {
    match mode {
        Blend16::Normal => source,
        Blend16::Multiply => backdrop * source,
        Blend16::Screen => 1.0 - (1.0 - backdrop) * (1.0 - source),
        Blend16::Overlay => {
            if backdrop <= 0.5 {
                2.0 * backdrop * source
            } else {
                1.0 - 2.0 * (1.0 - backdrop) * (1.0 - source)
            }
        }
        Blend16::Darken => backdrop.min(source),
        Blend16::Lighten => backdrop.max(source),
    }
}

/// Composite a source pixel over a backdrop using PDF's separable
/// blend formula followed by source-over alpha compositing.
pub fn composite_pixel16(backdrop: Pixel16, source: Pixel16, mode: Blend16) -> Pixel16 {
    let sa = clamp01(source.a);
    let ba = clamp01(backdrop.a);
    let out_a = sa + ba * (1.0 - sa);
    if out_a <= f64::EPSILON {
        return Pixel16::TRANSPARENT;
    }
    let channel = |bc: f64, sc: f64| {
        let blended = blend_channel(mode, bc, sc);
        let premultiplied = sa * ((1.0 - ba) * sc + ba * blended) + (1.0 - sa) * ba * bc;
        clamp01(premultiplied / out_a)
    };
    Pixel16 {
        r: channel(backdrop.r, source.r),
        g: channel(backdrop.g, source.g),
        b: channel(backdrop.b, source.b),
        a: out_a,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect16 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect16 {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Round16Result<Self> {
        if ![x, y, width, height].iter().all(|v| finite(*v)) || width < 0.0 || height < 0.0 {
            return Err(err_t("rectangle values must be finite and sizes non-negative"));
        }
        Ok(Rect16 {
            x,
            y,
            width,
            height,
        })
    }

    fn covers(self, px: usize, py: usize) -> bool {
        let cx = px as f64 + 0.5;
        let cy = py as f64 + 0.5;
        cx >= self.x && cx < self.x + self.width && cy >= self.y && cy < self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoftMaskKind16 {
    Alpha,
    Luminosity,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoftMask16 {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel16>,
    pub kind: SoftMaskKind16,
    pub backdrop: Pixel16,
    pub inverted: bool,
}

impl SoftMask16 {
    pub fn factor16(&self, x: usize, y: usize) -> Round16Result<f64> {
        if self.pixels.len() != self.width * self.height {
            return Err(err_t("soft mask pixel count does not match its dimensions"));
        }
        if x >= self.width || y >= self.height {
            return Ok(0.0);
        }
        let pixel = self.pixels[y * self.width + x];
        let value = match self.kind {
            SoftMaskKind16::Alpha => pixel.a,
            SoftMaskKind16::Luminosity => {
                let backdrop_luma = self.backdrop.luminance16();
                clamp01(backdrop_luma + pixel.a * (pixel.luminance16() - backdrop_luma))
            }
        };
        Ok(if self.inverted {
            1.0 - value
        } else {
            value
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupElement16 {
    pub rect: Rect16,
    pub color: Pixel16,
    pub blend: Blend16,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GroupNode16 {
    Element(GroupElement16),
    Group(Box<TransparencyGroup16>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransparencyGroup16 {
    pub id: String,
    pub opacity: f64,
    pub isolated: bool,
    pub knockout: bool,
    pub soft_mask: Option<SoftMask16>,
    pub children: Vec<GroupNode16>,
}

impl TransparencyGroup16 {
    pub fn new(id: &str, opacity: f64) -> Round16Result<Self> {
        if id.trim().is_empty() || !finite(opacity) || !(0.0..=1.0).contains(&opacity) {
            return Err(err_t("group needs a non-empty id and opacity in 0..=1"));
        }
        Ok(TransparencyGroup16 {
            id: id.to_string(),
            opacity,
            isolated: true,
            knockout: false,
            soft_mask: None,
            children: Vec::new(),
        })
    }

    pub fn element(mut self, element: GroupElement16) -> Self {
        self.children.push(GroupNode16::Element(element));
        self
    }

    pub fn group(mut self, group: TransparencyGroup16) -> Self {
        self.children.push(GroupNode16::Group(Box::new(group)));
        self
    }

    pub fn group_count16(&self) -> usize {
        1 + self
            .children
            .iter()
            .map(|child| match child {
                GroupNode16::Element(_) => 0,
                GroupNode16::Group(group) => group.group_count16(),
            })
            .sum::<usize>()
    }

    fn validate(&self, ids: &mut HashSet<String>, width: usize, height: usize) -> Round16Result<()> {
        if !ids.insert(self.id.clone()) {
            return Err(err_t(&format!("duplicate transparency group {}", self.id)));
        }
        if !finite(self.opacity) || !(0.0..=1.0).contains(&self.opacity) {
            return Err(err_t(&format!("group {} has invalid opacity", self.id)));
        }
        if let Some(mask) = &self.soft_mask {
            if mask.width != width || mask.height != height || mask.pixels.len() != width * height {
                return Err(err_t(&format!(
                    "group {} soft mask does not match the canvas",
                    self.id
                )));
            }
        }
        for child in &self.children {
            if let GroupNode16::Group(group) = child {
                group.validate(ids, width, height)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupRender16 {
    pub pixels: Vec<Pixel16>,
    pub visible_groups: usize,
    pub elements_painted: usize,
    pub pixels_changed: usize,
}

fn render_group_into(
    group: &TransparencyGroup16,
    backdrop: &[Pixel16],
    width: usize,
    height: usize,
    visible_groups: &mut usize,
    elements_painted: &mut usize,
) -> Round16Result<Vec<Pixel16>> {
    let initial: Vec<Pixel16> = if group.isolated {
        vec![Pixel16::TRANSPARENT; width * height]
    } else {
        backdrop.to_vec()
    };
    let mut buffer = initial.clone();
    for child in &group.children {
        match child {
            GroupNode16::Element(element) => {
                *elements_painted += 1;
                for y in 0..height {
                    for x in 0..width {
                        if !element.rect.covers(x, y) {
                            continue;
                        }
                        let index = y * width + x;
                        buffer[index] = if group.knockout {
                            let knocked = composite_pixel16(initial[index], element.color, element.blend);
                            if element.color.a <= f64::EPSILON {
                                buffer[index]
                            } else {
                                knocked
                            }
                        } else {
                            composite_pixel16(buffer[index], element.color, element.blend)
                        };
                    }
                }
            }
            GroupNode16::Group(child_group) => {
                buffer = render_group_into(
                    child_group,
                    &buffer,
                    width,
                    height,
                    visible_groups,
                    elements_painted,
                )?;
            }
        }
    }

    let mut output = backdrop.to_vec();
    let mut contributed = false;
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            let mask_factor = match &group.soft_mask {
                Some(mask) => mask.factor16(x, y)?,
                None => 1.0,
            };
            let scale = group.opacity * mask_factor;
            if scale <= f64::EPSILON || buffer[index].a <= f64::EPSILON {
                continue;
            }
            let before = output[index];
            output[index] = composite_pixel16(output[index], buffer[index].scaled_alpha(scale), Blend16::Normal);
            if (output[index].r - before.r).abs() > 1e-9
                || (output[index].g - before.g).abs() > 1e-9
                || (output[index].b - before.b).abs() > 1e-9
                || (output[index].a - before.a).abs() > 1e-9
            {
                contributed = true;
            }
        }
    }
    if contributed {
        *visible_groups += 1;
    }
    Ok(output)
}

/// Render a transparency group tree over a backdrop. Isolated groups
/// start from transparency; non-isolated groups start from the
/// backdrop. Knockout groups composite each element against the
/// group's initial backdrop instead of against prior elements.
pub fn render_transparency_group16(
    group: &TransparencyGroup16,
    backdrop: &[Pixel16],
    width: usize,
    height: usize,
) -> Round16Result<GroupRender16> {
    if width == 0 || height == 0 || backdrop.len() != width * height {
        return Err(err_t("backdrop dimensions do not match the canvas"));
    }
    group.validate(&mut HashSet::new(), width, height)?;
    let mut visible_groups = 0;
    let mut elements_painted = 0;
    let pixels = render_group_into(
        group,
        backdrop,
        width,
        height,
        &mut visible_groups,
        &mut elements_painted,
    )?;
    let pixels_changed = pixels
        .iter()
        .zip(backdrop)
        .filter(|(after, before)| {
            (after.r - before.r).abs() > 1e-9
                || (after.g - before.g).abs() > 1e-9
                || (after.b - before.b).abs() > 1e-9
                || (after.a - before.a).abs() > 1e-9
        })
        .count();
    Ok(GroupRender16 {
        pixels,
        visible_groups,
        elements_painted,
        pixels_changed,
    })
}

// ---------------------------------------------------------------------
// Font subset planning

#[derive(Debug, Clone, PartialEq)]
pub struct Glyph16 {
    pub id: u16,
    pub advance: u16,
    pub outline_bytes: usize,
    pub hint_bytes: usize,
    pub components: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ligature16 {
    pub components: Vec<u32>,
    pub glyph: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontModel16 {
    pub glyphs: Vec<Glyph16>,
    pub cmap: BTreeMap<u32, u16>,
    pub ligatures: Vec<Ligature16>,
    pub kerning: Vec<(u16, u16, i16)>,
    pub table_overhead: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingGlyphPolicy16 {
    Error,
    UseNotdef,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SubsetOptions16 {
    pub ligatures: bool,
    pub kerning: bool,
    pub hinting: bool,
    pub missing: MissingGlyphPolicy16,
}

impl Default for SubsetOptions16 {
    fn default() -> Self {
        SubsetOptions16 {
            ligatures: true,
            kerning: true,
            hinting: true,
            missing: MissingGlyphPolicy16::UseNotdef,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubsetPlan16 {
    pub retained: Vec<u16>,
    pub renumbered: BTreeMap<u16, u16>,
    pub cmap: BTreeMap<u32, u16>,
    pub ligatures: Vec<Ligature16>,
    pub kerning: Vec<(u16, u16, i16)>,
    pub missing_codepoints: Vec<u32>,
    pub estimated_bytes: usize,
    pub original_bytes: usize,
    pub saved_bytes: usize,
}

fn glyph_map(font: &FontModel16) -> Round16Result<BTreeMap<u16, &Glyph16>> {
    let mut map = BTreeMap::new();
    for glyph in &font.glyphs {
        if map.insert(glyph.id, glyph).is_some() {
            return Err(err_font(&format!("duplicate glyph id {}", glyph.id)));
        }
    }
    if !map.contains_key(&0) {
        return Err(err_font("font has no .notdef glyph 0"));
    }
    for glyph in &font.glyphs {
        for component in &glyph.components {
            if !map.contains_key(component) {
                return Err(err_font(&format!(
                    "glyph {} references missing component {}",
                    glyph.id, component
                )));
            }
        }
    }
    Ok(map)
}

fn add_glyph_closure(
    glyph_id: u16,
    glyphs: &BTreeMap<u16, &Glyph16>,
    retained: &mut BTreeSet<u16>,
    visiting: &mut HashSet<u16>,
) -> Round16Result<()> {
    if retained.contains(&glyph_id) {
        return Ok(());
    }
    if !visiting.insert(glyph_id) {
        return Err(err_font(&format!("composite glyph cycle at {glyph_id}")));
    }
    let glyph = glyphs
        .get(&glyph_id)
        .ok_or_else(|| err_font(&format!("missing glyph {glyph_id}")))?;
    for component in &glyph.components {
        add_glyph_closure(*component, glyphs, retained, visiting)?;
    }
    visiting.remove(&glyph_id);
    retained.insert(glyph_id);
    Ok(())
}

/// Plan a font subset: cmap glyphs plus composite closure, optional
/// ligature glyphs whose input codepoints are all requested, and
/// kerning pairs whose glyphs survive. Glyph 0 stays glyph 0.
pub fn plan_font_subset16(
    font: &FontModel16,
    codepoints: &[u32],
    options: SubsetOptions16,
) -> Round16Result<SubsetPlan16> {
    let glyphs = glyph_map(font)?;
    let requested: BTreeSet<u32> = codepoints.iter().copied().collect();
    let mut retained = BTreeSet::new();
    let mut missing_codepoints = Vec::new();
    add_glyph_closure(0, &glyphs, &mut retained, &mut HashSet::new())?;
    for codepoint in &requested {
        match font.cmap.get(codepoint) {
            Some(glyph) => add_glyph_closure(*glyph, &glyphs, &mut retained, &mut HashSet::new())?,
            None => {
                if options.missing == MissingGlyphPolicy16::Error {
                    return Err(err_font(&format!("no glyph for U+{codepoint:04X}")));
                }
                missing_codepoints.push(*codepoint);
            }
        }
    }

    let mut ligatures = Vec::new();
    if options.ligatures {
        for ligature in &font.ligatures {
            if ligature.components.len() >= 2
                && ligature.components.iter().all(|cp| requested.contains(cp))
            {
                add_glyph_closure(ligature.glyph, &glyphs, &mut retained, &mut HashSet::new())?;
                ligatures.push(ligature.clone());
            }
        }
    }

    let retained_vec: Vec<u16> = retained.iter().copied().collect();
    let renumbered: BTreeMap<u16, u16> = retained_vec
        .iter()
        .enumerate()
        .map(|(new_id, old_id)| (*old_id, new_id as u16))
        .collect();
    let cmap: BTreeMap<u32, u16> = requested
        .iter()
        .filter_map(|cp| font.cmap.get(cp).map(|glyph| (*cp, renumbered[glyph])))
        .collect();
    for ligature in &mut ligatures {
        ligature.glyph = renumbered[&ligature.glyph];
    }
    let kerning = if options.kerning {
        font.kerning
            .iter()
            .filter(|(left, right, _)| retained.contains(left) && retained.contains(right))
            .map(|(left, right, value)| (renumbered[left], renumbered[right], *value))
            .collect()
    } else {
        Vec::new()
    };

    let glyph_bytes = |ids: &BTreeSet<u16>, include_hinting: bool| {
        ids.iter()
            .map(|id| {
                let glyph = glyphs[id];
                glyph.outline_bytes + if include_hinting { glyph.hint_bytes } else { 0 } + 4
            })
            .sum::<usize>()
    };
    let all_ids: BTreeSet<u16> = glyphs.keys().copied().collect();
    let original_bytes = font.table_overhead
        + glyph_bytes(&all_ids, true)
        + font.cmap.len() * 6
        + font.ligatures.len() * 12
        + font.kerning.len() * 6;
    let estimated_bytes = font.table_overhead
        + glyph_bytes(&retained, options.hinting)
        + cmap.len() * 6
        + ligatures.len() * 12
        + kerning.len() * 6;

    Ok(SubsetPlan16 {
        retained: retained_vec,
        renumbered,
        cmap,
        ligatures,
        kerning,
        missing_codepoints,
        estimated_bytes,
        original_bytes,
        saved_bytes: original_bytes.saturating_sub(estimated_bytes),
    })
}

// ---------------------------------------------------------------------
// Dashed path stroking

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point16 {
    pub x: f64,
    pub y: f64,
}

impl Point16 {
    fn distance(self, other: Point16) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
    fn lerp(self, other: Point16, t: f64) -> Point16 {
        Point16 {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PathSegment16 {
    Line(Point16),
    Cubic(Point16, Point16, Point16),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DashPath16 {
    pub start: Point16,
    pub segments: Vec<PathSegment16>,
    pub closed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashCap16 {
    Butt,
    Square,
    Round,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DashJoin16 {
    Miter,
    Bevel,
    Round,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DashSpan16 {
    pub start_distance: f64,
    pub end_distance: f64,
    pub points: Vec<Point16>,
    pub polygon: Vec<Point16>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DashStroke16 {
    pub spans: Vec<DashSpan16>,
    pub path_length: f64,
    pub painted_length: f64,
    pub painted_area: f64,
    pub normalized_pattern: Vec<f64>,
}

fn cubic_point(p0: Point16, p1: Point16, p2: Point16, p3: Point16, t: f64) -> Point16 {
    let u = 1.0 - t;
    Point16 {
        x: u.powi(3) * p0.x + 3.0 * u.powi(2) * t * p1.x + 3.0 * u * t.powi(2) * p2.x + t.powi(3) * p3.x,
        y: u.powi(3) * p0.y + 3.0 * u.powi(2) * t * p1.y + 3.0 * u * t.powi(2) * p2.y + t.powi(3) * p3.y,
    }
}

fn flatten_path(path: &DashPath16) -> Round16Result<Vec<Point16>> {
    if !finite(path.start.x) || !finite(path.start.y) || path.segments.is_empty() {
        return Err(err_stroke("path needs a finite start and at least one segment"));
    }
    let mut points = vec![path.start];
    let mut current = path.start;
    for segment in &path.segments {
        match *segment {
            PathSegment16::Line(end) => {
                if !finite(end.x) || !finite(end.y) {
                    return Err(err_stroke("path points must be finite"));
                }
                points.push(end);
                current = end;
            }
            PathSegment16::Cubic(c1, c2, end) => {
                if ![c1, c2, end].iter().all(|p| finite(p.x) && finite(p.y)) {
                    return Err(err_stroke("path points must be finite"));
                }
                for step in 1..=24 {
                    points.push(cubic_point(current, c1, c2, end, step as f64 / 24.0));
                }
                current = end;
            }
        }
    }
    if path.closed && points.last().copied() != Some(path.start) {
        points.push(path.start);
    }
    points.retain(|p| finite(p.x) && finite(p.y));
    if points.len() < 2 {
        return Err(err_stroke("flattened path has no length"));
    }
    Ok(points)
}

fn point_at_distance(points: &[Point16], cumulative: &[f64], distance: f64) -> Point16 {
    let total = *cumulative.last().unwrap();
    let d = distance.clamp(0.0, total);
    for i in 1..points.len() {
        if d <= cumulative[i] {
            let segment = cumulative[i] - cumulative[i - 1];
            let t = if segment <= f64::EPSILON {
                0.0
            } else {
                (d - cumulative[i - 1]) / segment
            };
            return points[i - 1].lerp(points[i], t);
        }
    }
    *points.last().unwrap()
}

fn subpath(points: &[Point16], cumulative: &[f64], start: f64, end: f64) -> Vec<Point16> {
    let mut out = vec![point_at_distance(points, cumulative, start)];
    for i in 1..points.len() - 1 {
        if cumulative[i] > start && cumulative[i] < end {
            out.push(points[i]);
        }
    }
    out.push(point_at_distance(points, cumulative, end));
    out
}

fn polygon_area(points: &[Point16]) -> f64 {
    let mut sum = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    (sum / 2.0).abs()
}

fn stroke_polygon(points: &[Point16], width: f64, cap: DashCap16, join: DashJoin16) -> Vec<Point16> {
    if points.len() < 2 {
        return Vec::new();
    }
    let half = width / 2.0;
    let mut left = Vec::new();
    let mut right = Vec::new();
    for i in 0..points.len() {
        let (dx, dy) = if i == 0 {
            (points[1].x - points[0].x, points[1].y - points[0].y)
        } else if i + 1 == points.len() {
            (points[i].x - points[i - 1].x, points[i].y - points[i - 1].y)
        } else {
            (points[i + 1].x - points[i - 1].x, points[i + 1].y - points[i - 1].y)
        };
        let len = (dx * dx + dy * dy).sqrt().max(f64::EPSILON);
        let nx = -dy / len;
        let ny = dx / len;
        let mut scale = 1.0;
        if join == DashJoin16::Miter && i > 0 && i + 1 < points.len() {
            let ax = points[i].x - points[i - 1].x;
            let ay = points[i].y - points[i - 1].y;
            let bx = points[i + 1].x - points[i].x;
            let by = points[i + 1].y - points[i].y;
            let alen = (ax * ax + ay * ay).sqrt().max(f64::EPSILON);
            let blen = (bx * bx + by * by).sqrt().max(f64::EPSILON);
            let dot = ((ax * bx + ay * by) / (alen * blen)).clamp(-1.0, 1.0);
            let half_angle_cos = ((1.0 + dot) / 2.0).sqrt().max(0.25);
            scale = (1.0 / half_angle_cos).min(4.0);
        }
        left.push(Point16 {
            x: points[i].x + nx * half * scale,
            y: points[i].y + ny * half * scale,
        });
        right.push(Point16 {
            x: points[i].x - nx * half * scale,
            y: points[i].y - ny * half * scale,
        });
    }
    if cap == DashCap16::Square {
        let start_dir = (
            points[1].x - points[0].x,
            points[1].y - points[0].y,
        );
        let start_len = (start_dir.0.powi(2) + start_dir.1.powi(2)).sqrt().max(f64::EPSILON);
        let end_index = points.len() - 1;
        let end_dir = (
            points[end_index].x - points[end_index - 1].x,
            points[end_index].y - points[end_index - 1].y,
        );
        let end_len = (end_dir.0.powi(2) + end_dir.1.powi(2)).sqrt().max(f64::EPSILON);
        left[0].x -= start_dir.0 / start_len * half;
        left[0].y -= start_dir.1 / start_len * half;
        right[0].x -= start_dir.0 / start_len * half;
        right[0].y -= start_dir.1 / start_len * half;
        left[end_index].x += end_dir.0 / end_len * half;
        left[end_index].y += end_dir.1 / end_len * half;
        right[end_index].x += end_dir.0 / end_len * half;
        right[end_index].y += end_dir.1 / end_len * half;
    }
    let mut polygon = left;
    if cap == DashCap16::Round {
        let end = *points.last().unwrap();
        let prev = points[points.len() - 2];
        let angle = (end.y - prev.y).atan2(end.x - prev.x);
        for step in 1..8 {
            let a = angle + std::f64::consts::FRAC_PI_2 - step as f64 * std::f64::consts::PI / 8.0;
            polygon.push(Point16 {
                x: end.x + a.cos() * half,
                y: end.y + a.sin() * half,
            });
        }
    }
    polygon.extend(right.into_iter().rev());
    if cap == DashCap16::Round {
        let start = points[0];
        let next = points[1];
        let angle = (next.y - start.y).atan2(next.x - start.x);
        for step in 1..8 {
            let a = angle - std::f64::consts::FRAC_PI_2 - step as f64 * std::f64::consts::PI / 8.0;
            polygon.push(Point16 {
                x: start.x + a.cos() * half,
                y: start.y + a.sin() * half,
            });
        }
    }
    polygon
}

/// Stroke a path with a dash pattern. Odd-length patterns repeat
/// twice, phase is reduced modulo the pattern, dash state carries
/// across vertices and flattened cubic segments, and each painted
/// span gets a cap/join-aware stroke polygon.
pub fn stroke_dashed16(
    path: &DashPath16,
    pattern: &[f64],
    phase: f64,
    width: f64,
    cap: DashCap16,
    join: DashJoin16,
) -> Round16Result<DashStroke16> {
    if pattern.is_empty() || !finite(phase) || !finite(width) || width <= 0.0 {
        return Err(err_stroke("dash pattern, phase, and width must be valid"));
    }
    if pattern.iter().any(|v| !finite(*v) || *v < 0.0) || pattern.iter().all(|v| *v == 0.0) {
        return Err(err_stroke("dash pattern entries must be non-negative with a positive total"));
    }
    let mut normalized = pattern.to_vec();
    if normalized.len() % 2 == 1 {
        normalized.extend(pattern.iter().copied());
    }
    let pattern_total: f64 = normalized.iter().sum();
    let points = flatten_path(path)?;
    let mut cumulative = vec![0.0];
    for i in 1..points.len() {
        cumulative.push(cumulative[i - 1] + points[i - 1].distance(points[i]));
    }
    let total = *cumulative.last().unwrap();
    if total <= f64::EPSILON {
        return Err(err_stroke("path length is zero"));
    }

    let mut pattern_index = 0usize;
    let mut pattern_offset = phase.rem_euclid(pattern_total);
    while pattern_offset >= normalized[pattern_index] {
        pattern_offset -= normalized[pattern_index];
        pattern_index = (pattern_index + 1) % normalized.len();
        if normalized[pattern_index] == 0.0 && pattern_offset == 0.0 {
            pattern_index = (pattern_index + 1) % normalized.len();
        }
    }
    let mut distance = 0.0;
    let mut spans = Vec::new();
    let mut painted_length = 0.0;
    while distance < total - 1e-9 {
        let remaining_in_entry = normalized[pattern_index] - pattern_offset;
        if remaining_in_entry <= f64::EPSILON {
            pattern_index = (pattern_index + 1) % normalized.len();
            pattern_offset = 0.0;
            continue;
        }
        let end = (distance + remaining_in_entry).min(total);
        if pattern_index % 2 == 0 && end > distance {
            let span_points = subpath(&points, &cumulative, distance, end);
            let polygon = stroke_polygon(&span_points, width, cap, join);
            painted_length += end - distance;
            spans.push(DashSpan16 {
                start_distance: distance,
                end_distance: end,
                points: span_points,
                polygon,
            });
        }
        distance = end;
        pattern_offset = 0.0;
        pattern_index = (pattern_index + 1) % normalized.len();
    }
    let painted_area = spans.iter().map(|span| polygon_area(&span.polygon)).sum();
    Ok(DashStroke16 {
        spans,
        path_length: total,
        painted_length,
        painted_area,
        normalized_pattern: normalized,
    })
}

// ---------------------------------------------------------------------
// Image interpolation

#[derive(Debug, Clone, PartialEq)]
pub struct Image16 {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterpolationQuality16 {
    None,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResampleFilter16 {
    Nearest,
    Bilinear,
    Bicubic,
    Lanczos3,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResampleReport16 {
    pub image: Image16,
    pub filter: ResampleFilter16,
    pub scale_x: f64,
    pub scale_y: f64,
    pub mean_alpha: f64,
}

fn kernel(filter: ResampleFilter16, x: f64) -> f64 {
    let ax = x.abs();
    match filter {
        ResampleFilter16::Nearest => {
            if ax < 0.5 {
                1.0
            } else {
                0.0
            }
        }
        ResampleFilter16::Bilinear => (1.0 - ax).max(0.0),
        ResampleFilter16::Bicubic => {
            let a = -0.5;
            if ax < 1.0 {
                (a + 2.0) * ax.powi(3) - (a + 3.0) * ax.powi(2) + 1.0
            } else if ax < 2.0 {
                a * ax.powi(3) - 5.0 * a * ax.powi(2) + 8.0 * a * ax - 4.0 * a
            } else {
                0.0
            }
        }
        ResampleFilter16::Lanczos3 => {
            if ax >= 3.0 {
                0.0
            } else if ax <= f64::EPSILON {
                1.0
            } else {
                let pi_x = std::f64::consts::PI * x;
                3.0 * pi_x.sin() * (pi_x / 3.0).sin() / (pi_x * pi_x)
            }
        }
    }
}

fn support(filter: ResampleFilter16) -> f64 {
    match filter {
        ResampleFilter16::Nearest => 0.5,
        ResampleFilter16::Bilinear => 1.0,
        ResampleFilter16::Bicubic => 2.0,
        ResampleFilter16::Lanczos3 => 3.0,
    }
}

fn choose_filter(quality: InterpolationQuality16, scale: f64) -> ResampleFilter16 {
    match quality {
        InterpolationQuality16::None => ResampleFilter16::Nearest,
        InterpolationQuality16::Low => {
            if scale < 0.5 {
                ResampleFilter16::Bilinear
            } else {
                ResampleFilter16::Nearest
            }
        }
        InterpolationQuality16::Medium => {
            if scale < 0.75 {
                ResampleFilter16::Bicubic
            } else {
                ResampleFilter16::Bilinear
            }
        }
        InterpolationQuality16::High => ResampleFilter16::Lanczos3,
    }
}

fn sample_premultiplied(image: &Image16, x: i64, y: i64) -> [f64; 4] {
    let sx = x.clamp(0, image.width as i64 - 1) as usize;
    let sy = y.clamp(0, image.height as i64 - 1) as usize;
    let p = image.pixels[sy * image.width + sx];
    [p.r * p.a, p.g * p.a, p.b * p.a, p.a]
}

/// Resize an image in premultiplied-alpha space. Downsampling widens
/// the filter footprint by the inverse scale; quality selects the
/// kernel family. Transparent neighbors therefore do not bleed
/// their stored RGB into visible edges.
pub fn resize_image16(
    image: &Image16,
    width: usize,
    height: usize,
    quality: InterpolationQuality16,
) -> Round16Result<ResampleReport16> {
    if image.width == 0 || image.height == 0 || image.pixels.len() != image.width * image.height {
        return Err(err_image("source image dimensions do not match its pixels"));
    }
    if width == 0 || height == 0 {
        return Err(err_image("target dimensions must be positive"));
    }
    let scale_x = width as f64 / image.width as f64;
    let scale_y = height as f64 / image.height as f64;
    let filter = choose_filter(quality, scale_x.min(scale_y));
    let footprint_x = support(filter) / scale_x.min(1.0);
    let footprint_y = support(filter) / scale_y.min(1.0);
    let mut pixels = Vec::with_capacity(width * height);
    for oy in 0..height {
        let center_y = (oy as f64 + 0.5) / scale_y - 0.5;
        let y_start = (center_y - footprint_y).ceil() as i64;
        let y_end = (center_y + footprint_y).floor() as i64;
        for ox in 0..width {
            let center_x = (ox as f64 + 0.5) / scale_x - 0.5;
            let x_start = (center_x - footprint_x).ceil() as i64;
            let x_end = (center_x + footprint_x).floor() as i64;
            let mut acc = [0.0; 4];
            let mut weight_sum = 0.0;
            for sy in y_start..=y_end {
                let wy = kernel(filter, (sy as f64 - center_y) * scale_y.min(1.0));
                if wy == 0.0 {
                    continue;
                }
                for sx in x_start..=x_end {
                    let wx = kernel(filter, (sx as f64 - center_x) * scale_x.min(1.0));
                    let weight = wx * wy;
                    if weight == 0.0 {
                        continue;
                    }
                    let sample = sample_premultiplied(image, sx, sy);
                    for channel in 0..4 {
                        acc[channel] += sample[channel] * weight;
                    }
                    weight_sum += weight;
                }
            }
            if weight_sum.abs() <= f64::EPSILON {
                let sx = center_x.round() as i64;
                let sy = center_y.round() as i64;
                acc = sample_premultiplied(image, sx, sy);
                weight_sum = 1.0;
            }
            let a = clamp01(acc[3] / weight_sum);
            let unpremultiply = |channel: f64| {
                if a <= f64::EPSILON {
                    0.0
                } else {
                    clamp01(channel / weight_sum / a)
                }
            };
            pixels.push(Pixel16 {
                r: unpremultiply(acc[0]),
                g: unpremultiply(acc[1]),
                b: unpremultiply(acc[2]),
                a,
            });
        }
    }
    let mean_alpha = pixels.iter().map(|p| p.a).sum::<f64>() / pixels.len() as f64;
    Ok(ResampleReport16 {
        image: Image16 {
            width,
            height,
            pixels,
        },
        filter,
        scale_x,
        scale_y,
        mean_alpha,
    })
}

pub fn image_mse16(a: &Image16, b: &Image16) -> Round16Result<f64> {
    if a.width != b.width || a.height != b.height || a.pixels.len() != b.pixels.len() {
        return Err(err_image("images must have matching dimensions"));
    }
    let sum: f64 = a
        .pixels
        .iter()
        .zip(&b.pixels)
        .map(|(x, y)| {
            (x.r - y.r).powi(2) + (x.g - y.g).powi(2) + (x.b - y.b).powi(2) + (x.a - y.a).powi(2)
        })
        .sum();
    Ok(sum / (a.pixels.len() as f64 * 4.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(r: f64, g: f64, b: f64, a: f64) -> Pixel16 {
        Pixel16::new(r, g, b, a).unwrap()
    }

    fn element(x: f64, y: f64, w: f64, h: f64, color: Pixel16) -> GroupElement16 {
        GroupElement16 {
            rect: Rect16::new(x, y, w, h).unwrap(),
            color,
            blend: Blend16::Normal,
        }
    }

    #[test]
    fn blend_modes_match_pdf_formulas() {
        let backdrop = px(0.25, 0.5, 0.75, 1.0);
        let source = px(0.5, 0.5, 0.5, 1.0);
        let multiply = composite_pixel16(backdrop, source, Blend16::Multiply);
        assert!((multiply.r - 0.125).abs() < 1e-12);
        assert!((multiply.g - 0.25).abs() < 1e-12);
        let screen = composite_pixel16(backdrop, source, Blend16::Screen);
        assert!((screen.r - 0.625).abs() < 1e-12);
        assert!((screen.b - 0.875).abs() < 1e-12);
    }

    #[test]
    fn isolated_group_opacity_applies_once() {
        let backdrop = vec![px(0.0, 0.0, 1.0, 1.0); 4];
        let group = TransparencyGroup16::new("g", 0.5)
            .unwrap()
            .element(element(0.0, 0.0, 2.0, 2.0, px(1.0, 0.0, 0.0, 1.0)))
            .element(element(0.0, 0.0, 2.0, 2.0, px(1.0, 0.0, 0.0, 1.0)));
        let rendered = render_transparency_group16(&group, &backdrop, 2, 2).unwrap();
        assert!((rendered.pixels[0].r - 0.5).abs() < 1e-12);
        assert!((rendered.pixels[0].b - 0.5).abs() < 1e-12);
        assert_eq!(rendered.visible_groups, 1);
    }

    #[test]
    fn knockout_elements_do_not_stack() {
        let backdrop = vec![px(0.0, 0.0, 0.0, 1.0); 1];
        let mut group = TransparencyGroup16::new("k", 1.0).unwrap();
        group.knockout = true;
        group = group
            .element(element(0.0, 0.0, 1.0, 1.0, px(1.0, 0.0, 0.0, 0.5)))
            .element(element(0.0, 0.0, 1.0, 1.0, px(0.0, 1.0, 0.0, 0.5)));
        let rendered = render_transparency_group16(&group, &backdrop, 1, 1).unwrap();
        assert!((rendered.pixels[0].r - 0.0).abs() < 1e-12);
        assert!((rendered.pixels[0].g - 0.5).abs() < 1e-12);
    }

    #[test]
    fn nested_groups_count_only_visible_contributors() {
        let backdrop = vec![px(0.0, 0.0, 0.0, 1.0); 4];
        let visible_child = TransparencyGroup16::new("child", 1.0)
            .unwrap()
            .element(element(0.0, 0.0, 1.0, 1.0, px(1.0, 0.0, 0.0, 1.0)));
        let invisible_child = TransparencyGroup16::new("hidden", 0.0)
            .unwrap()
            .element(element(1.0, 0.0, 1.0, 1.0, px(0.0, 1.0, 0.0, 1.0)));
        let root = TransparencyGroup16::new("root", 1.0)
            .unwrap()
            .group(visible_child)
            .group(invisible_child);
        let rendered = render_transparency_group16(&root, &backdrop, 2, 2).unwrap();
        assert_eq!(root.group_count16(), 3);
        assert_eq!(rendered.visible_groups, 2);
        assert_eq!(rendered.pixels_changed, 1);
    }

    #[test]
    fn soft_masks_use_alpha_luminosity_and_inversion() {
        let mask = SoftMask16 {
            width: 2,
            height: 1,
            pixels: vec![px(1.0, 1.0, 1.0, 0.25), px(0.0, 0.0, 0.0, 1.0)],
            kind: SoftMaskKind16::Luminosity,
            backdrop: px(0.0, 0.0, 0.0, 1.0),
            inverted: false,
        };
        assert!((mask.factor16(0, 0).unwrap() - 0.25).abs() < 1e-12);
        assert!((mask.factor16(1, 0).unwrap() - 0.0).abs() < 1e-12);
        let mut inverted = mask.clone();
        inverted.inverted = true;
        assert!((inverted.factor16(0, 0).unwrap() - 0.75).abs() < 1e-12);
    }

    fn font() -> FontModel16 {
        FontModel16 {
            glyphs: vec![
                Glyph16 { id: 0, advance: 500, outline_bytes: 10, hint_bytes: 2, components: vec![] },
                Glyph16 { id: 1, advance: 600, outline_bytes: 20, hint_bytes: 4, components: vec![] },
                Glyph16 { id: 2, advance: 600, outline_bytes: 20, hint_bytes: 4, components: vec![] },
                Glyph16 { id: 3, advance: 650, outline_bytes: 30, hint_bytes: 5, components: vec![1, 4] },
                Glyph16 { id: 4, advance: 200, outline_bytes: 8, hint_bytes: 1, components: vec![] },
                Glyph16 { id: 5, advance: 900, outline_bytes: 40, hint_bytes: 6, components: vec![] },
                Glyph16 { id: 6, advance: 700, outline_bytes: 35, hint_bytes: 3, components: vec![] },
            ],
            cmap: BTreeMap::from([(65, 1), (66, 2), (67, 3), (68, 6)]),
            ligatures: vec![Ligature16 { components: vec![65, 66], glyph: 5 }],
            kerning: vec![(1, 2, -40), (1, 6, -20)],
            table_overhead: 100,
        }
    }

    #[test]
    fn subset_keeps_composite_closure_and_renumbers() {
        let plan = plan_font_subset16(&font(), &[67], SubsetOptions16::default()).unwrap();
        assert_eq!(plan.retained, vec![0, 1, 3, 4]);
        assert_eq!(plan.cmap[&67], 2);
        assert_eq!(plan.renumbered[&4], 3);
    }

    #[test]
    fn subset_adds_ligature_only_when_inputs_requested() {
        let with = plan_font_subset16(&font(), &[65, 66], SubsetOptions16::default()).unwrap();
        assert!(with.retained.contains(&5));
        assert_eq!(with.ligatures.len(), 1);
        let without = plan_font_subset16(&font(), &[65], SubsetOptions16::default()).unwrap();
        assert!(!without.retained.contains(&5));
        assert!(without.ligatures.is_empty());
    }

    #[test]
    fn subset_filters_kerning_and_reports_missing() {
        let plan = plan_font_subset16(&font(), &[65, 66, 0x10FFFF], SubsetOptions16::default()).unwrap();
        assert_eq!(plan.kerning, vec![(1, 2, -40)]);
        assert_eq!(plan.missing_codepoints, vec![0x10FFFF]);
        assert!(plan.saved_bytes > 0);
    }

    #[test]
    fn subset_missing_error_policy_refuses() {
        let options = SubsetOptions16 {
            missing: MissingGlyphPolicy16::Error,
            ..SubsetOptions16::default()
        };
        assert!(plan_font_subset16(&font(), &[0x10FFFF], options).is_err());
    }

    #[test]
    fn subset_rejects_composite_cycles() {
        let mut bad = font();
        bad.glyphs[1].components = vec![3];
        assert!(plan_font_subset16(&bad, &[67], SubsetOptions16::default()).is_err());
    }

    fn line_path() -> DashPath16 {
        DashPath16 {
            start: Point16 { x: 0.0, y: 0.0 },
            segments: vec![
                PathSegment16::Line(Point16 { x: 30.0, y: 0.0 }),
                PathSegment16::Line(Point16 { x: 30.0, y: 40.0 }),
            ],
            closed: false,
        }
    }

    #[test]
    fn dash_phase_carries_across_vertices() {
        let stroke = stroke_dashed16(&line_path(), &[20.0, 10.0], 5.0, 2.0, DashCap16::Butt, DashJoin16::Bevel).unwrap();
        assert!((stroke.path_length - 70.0).abs() < 1e-12);
        assert_eq!(stroke.spans[0].start_distance, 0.0);
        assert_eq!(stroke.spans[0].end_distance, 15.0);
        assert!(stroke.spans.iter().any(|span| span.start_distance < 30.0 && span.end_distance > 30.0));
        assert!((stroke.painted_length - 50.0).abs() < 1e-9);
    }

    #[test]
    fn odd_dash_pattern_repeats_twice() {
        let stroke = stroke_dashed16(&line_path(), &[5.0, 5.0, 10.0], 0.0, 1.0, DashCap16::Butt, DashJoin16::Bevel).unwrap();
        assert_eq!(stroke.normalized_pattern, vec![5.0, 5.0, 10.0, 5.0, 5.0, 10.0]);
    }

    #[test]
    fn square_and_round_caps_add_area() {
        let butt = stroke_dashed16(&line_path(), &[20.0, 100.0], 0.0, 4.0, DashCap16::Butt, DashJoin16::Bevel).unwrap();
        let square = stroke_dashed16(&line_path(), &[20.0, 100.0], 0.0, 4.0, DashCap16::Square, DashJoin16::Bevel).unwrap();
        let round = stroke_dashed16(&line_path(), &[20.0, 100.0], 0.0, 4.0, DashCap16::Round, DashJoin16::Bevel).unwrap();
        assert!(square.painted_area > butt.painted_area);
        assert!(round.painted_area > butt.painted_area);
        assert!(round.spans[0].polygon.len() > square.spans[0].polygon.len());
    }

    #[test]
    fn cubic_path_dashes_by_flattened_arc_length() {
        let path = DashPath16 {
            start: Point16 { x: 0.0, y: 0.0 },
            segments: vec![PathSegment16::Cubic(
                Point16 { x: 0.0, y: 30.0 },
                Point16 { x: 30.0, y: 30.0 },
                Point16 { x: 30.0, y: 0.0 },
            )],
            closed: false,
        };
        let stroke = stroke_dashed16(&path, &[10.0, 10.0], 0.0, 2.0, DashCap16::Butt, DashJoin16::Round).unwrap();
        assert!(stroke.path_length > 45.0);
        assert!(stroke.spans.len() >= 3);
        assert!(stroke.spans.iter().all(|span| span.polygon.len() >= 4));
    }

    #[test]
    fn dash_rejects_zero_pattern_and_width() {
        assert!(stroke_dashed16(&line_path(), &[0.0, 0.0], 0.0, 1.0, DashCap16::Butt, DashJoin16::Bevel).is_err());
        assert!(stroke_dashed16(&line_path(), &[1.0], 0.0, 0.0, DashCap16::Butt, DashJoin16::Bevel).is_err());
    }

    fn gradient_image() -> Image16 {
        Image16 {
            width: 4,
            height: 1,
            pixels: vec![
                px(0.0, 0.0, 0.0, 1.0),
                px(1.0 / 3.0, 0.0, 0.0, 1.0),
                px(2.0 / 3.0, 0.0, 0.0, 1.0),
                px(1.0, 0.0, 0.0, 1.0),
            ],
        }
    }

    #[test]
    fn quality_selects_expected_filters() {
        let image = gradient_image();
        assert_eq!(resize_image16(&image, 8, 1, InterpolationQuality16::None).unwrap().filter, ResampleFilter16::Nearest);
        assert_eq!(resize_image16(&image, 8, 1, InterpolationQuality16::Medium).unwrap().filter, ResampleFilter16::Bilinear);
        assert_eq!(resize_image16(&image, 2, 1, InterpolationQuality16::Medium).unwrap().filter, ResampleFilter16::Bicubic);
        assert_eq!(resize_image16(&image, 2, 1, InterpolationQuality16::High).unwrap().filter, ResampleFilter16::Lanczos3);
    }

    #[test]
    fn bilinear_upscale_interpolates_between_pixels() {
        let resized = resize_image16(&gradient_image(), 7, 1, InterpolationQuality16::Medium).unwrap();
        assert!((resized.image.pixels[1].r - 0.119).abs() < 0.02);
        assert!((resized.image.pixels[3].r - 0.5).abs() < 0.02);
        assert!((resized.image.pixels[5].r - 0.881).abs() < 0.02);
    }

    #[test]
    fn premultiplied_resize_prevents_transparent_color_bleed() {
        let image = Image16 {
            width: 2,
            height: 1,
            pixels: vec![px(1.0, 0.0, 0.0, 1.0), px(0.0, 0.0, 1.0, 0.0)],
        };
        let resized = resize_image16(&image, 3, 1, InterpolationQuality16::Medium).unwrap();
        let middle = resized.image.pixels[1];
        assert!(middle.a > 0.4 && middle.a < 0.6);
        assert!(middle.r > 0.99);
        assert!(middle.b < 0.01);
    }

    #[test]
    fn downscale_averages_and_reports_alpha() {
        let resized = resize_image16(&gradient_image(), 1, 1, InterpolationQuality16::High).unwrap();
        assert!((resized.image.pixels[0].r - 0.5).abs() < 0.05);
        assert!((resized.mean_alpha - 1.0).abs() < 1e-12);
        assert_eq!(resized.scale_x, 0.25);
    }

    #[test]
    fn image_mse_is_zero_for_identical_images() {
        let image = gradient_image();
        assert_eq!(image_mse16(&image, &image).unwrap(), 0.0);
        let resized = resize_image16(&image, 4, 1, InterpolationQuality16::None).unwrap();
        assert!(image_mse16(&image, &resized.image).unwrap() < 1e-12);
    }
}
